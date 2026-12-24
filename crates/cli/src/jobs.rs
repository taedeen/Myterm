//! Scheduled jobs: `myterm jobs` (any device) and `myterm runner` (the
//! always-on machine that runs them). See docs/scheduled-broadcast.md.
//!
//! The runner is a device of its own, with its own data folder
//! (`~/.local/share/myterm-runner`), so the person's own `myterm` commands on
//! the same machine never write over its store, and it shows in the Devices
//! list under its own name (revoke it there to stop every job at once).
//!
//! Synced: the jobs (written by any device) and their runs (written by the
//! runner, in a ring of slots per job). Kept on the runner only: approvals,
//! the runner's state, and its alert webhook. Sync alone can never make a
//! runner run something: a job runs only with an approval made on the
//! runner, for exactly the command, schedule and hosts (with their addresses,
//! users and jump hosts) that run.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use croner::Cron;
use myterm_ffi::api::{HostDto, JobDto, JobRunDto, JOB_RUN_SLOTS};
use serde_json::{json, Map, Value};

use crate::picker::CloneDto;
use crate::store::{write_private, Store};

/// One-off jobs: an approval lasts at most this long.
pub const MAX_APPROVAL_ONCE: i64 = 96 * 3600;
/// Repeating jobs keep their approval at most this long.
pub const MAX_APPROVAL_REPEATING: i64 = 365 * 24 * 3600;
/// A run this late (the runner was off or locked) is recorded as missed.
const LATE_LIMIT: i64 = 3600;
/// Output kept per host per run.
const OUTPUT_TAIL: usize = 4096;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ------------------------------------------------------------ schedules

pub enum Schedule {
    Once(i64),
    Cron { cron: Box<Cron>, tz: Tz, pattern: String },
}

impl Schedule {
    /// `once:<RFC 3339>` or `cron:[CRON_TZ=<zone> ]<5 fields>`.
    pub fn parse(s: &str) -> Result<Schedule> {
        let s = s.trim();
        if let Some(t) = s.strip_prefix("once:") {
            let dt = DateTime::parse_from_rfc3339(t.trim()).with_context(|| format!("bad time {t:?}"))?;
            return Ok(Schedule::Once(dt.timestamp()));
        }
        let Some(rest) = s.strip_prefix("cron:") else {
            bail!("a schedule is once:<time> or cron:<pattern>");
        };
        let mut rest = rest.trim();
        let mut tz = Tz::UTC;
        if let Some(r) = rest.strip_prefix("CRON_TZ=") {
            let (zone, pattern) = r.split_once(char::is_whitespace).ok_or_else(|| anyhow!("CRON_TZ needs a pattern after it"))?;
            tz = zone.parse::<Tz>().map_err(|_| anyhow!("unknown time zone {zone}"))?;
            rest = pattern.trim();
        }
        let fields = rest.split_whitespace().count();
        if !(rest.starts_with('@') || fields == 5) {
            bail!("a cron pattern has 5 fields: minute hour day-of-month month day-of-week (e.g. \"15 3 * * 0\")");
        }
        let cron = Cron::from_str(rest).map_err(|e| anyhow!("bad cron pattern {rest:?}: {e}"))?;
        Ok(Schedule::Cron { cron: Box::new(cron), tz, pattern: rest.to_string() })
    }

    pub fn repeating(&self) -> bool {
        matches!(self, Schedule::Cron { .. })
    }

    pub fn max_approval(&self) -> i64 {
        if self.repeating() { MAX_APPROVAL_REPEATING } else { MAX_APPROVAL_ONCE }
    }

    /// The first run time strictly after `t` (Unix seconds).
    pub fn next_after(&self, t: i64) -> Option<i64> {
        match self {
            Schedule::Once(at) => (*at > t).then_some(*at),
            Schedule::Cron { cron, tz, .. } => {
                let start = tz.timestamp_opt(t, 0).single()?;
                cron.find_next_occurrence(&start, false).ok().map(|d| d.timestamp())
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Schedule::Once(at) => format!("once at {}", fmt(*at)),
            Schedule::Cron { cron, tz, pattern } => format!("{} ({pattern}, {tz})", cron.describe()),
        }
    }
}

/// This machine's time zone name (for `--cron` without `--tz`).
pub fn local_tz() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        if tz.parse::<Tz>().is_ok() {
            return tz;
        }
    }
    if let Ok(name) = fs::read_to_string("/etc/timezone") {
        if name.trim().parse::<Tz>().is_ok() {
            return name.trim().to_string();
        }
    }
    if let Ok(link) = fs::read_link("/etc/localtime") {
        let p = link.to_string_lossy().to_string();
        if let Some((_, name)) = p.split_once("zoneinfo/") {
            if name.parse::<Tz>().is_ok() {
                return name.to_string();
            }
        }
    }
    "UTC".into()
}

/// `--at "2026-12-25 03:00"` (in `tz`) or an RFC 3339 time, to `once:`.
pub fn once_schedule(at: &str, tz: &str) -> Result<String> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(at.trim()) {
        return Ok(format!("once:{}", dt.to_rfc3339()));
    }
    let zone: Tz = tz.parse().map_err(|_| anyhow!("unknown time zone {tz}"))?;
    let naive = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(at.trim(), f).ok())
        .ok_or_else(|| anyhow!("--at takes a time like \"2026-12-25 03:00\""))?;
    let dt = zone.from_local_datetime(&naive).earliest().ok_or_else(|| anyhow!("{at} doesn't exist in {tz} (a clock change)"))?;
    Ok(format!("once:{}", dt.to_rfc3339()))
}

pub fn fmt(t: i64) -> String {
    if t <= 0 {
        return "-".into();
    }
    let tz: Tz = local_tz().parse().unwrap_or(Tz::UTC);
    match tz.timestamp_opt(t, 0).single() {
        Some(d) => d.format("%Y-%m-%d %H:%M %Z").to_string(),
        None => t.to_string(),
    }
}

/// "96h", "30d", "90m" to seconds.
pub fn parse_duration(s: &str) -> Result<i64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num.parse().map_err(|_| anyhow!("durations look like 24h or 30d"))?;
    Ok(n * match unit {
        "m" => 60,
        "h" | "" => 3600,
        "d" => 86400,
        _ => bail!("durations look like 24h or 30d"),
    })
}

// ------------------------------------------------------------ what a job runs

/// A job resolved against the vault: the exact command and hosts that run.
pub struct Resolved {
    pub command: String,
    pub schedule: Schedule,
    pub hosts: Vec<HostDto>,
    /// host id -> "user@address:port>user@address:port" (jump hosts first).
    pub routes: BTreeMap<String, String>,
    /// SHA-256 of command, schedule and runner.
    pub core: String,
}

pub fn resolve(store: &Store, job: &JobDto) -> Result<Resolved> {
    let command = if job.snippet_id.is_empty() {
        job.command.clone()
    } else {
        let s = store
            .engine
            .list_snippets()
            .into_iter()
            .find(|s| s.id == job.snippet_id)
            .ok_or_else(|| anyhow!("its snippet was deleted"))?;
        if !s.params.is_empty() {
            bail!("its snippet asks for values ({{{{{}}}}}), which a scheduled job can't give", s.params.join("}}, {{"));
        }
        s.body
    };
    if command.trim().is_empty() {
        bail!("it has no command");
    }
    let schedule = Schedule::parse(&job.schedule)?;
    let all = store.engine.list_hosts();
    let mut hosts: Vec<HostDto> = Vec::new();
    for id in &job.host_ids {
        if let Some(h) = all.iter().find(|h| &h.id == id) {
            if !hosts.iter().any(|x| x.id == h.id) {
                hosts.push(h.clone_dto());
            }
        }
    }
    for t in &job.tags {
        let t = t.to_lowercase();
        for h in all.iter().filter(|h| h.tags.iter().any(|x| x.to_lowercase() == t)) {
            if !hosts.iter().any(|x| x.id == h.id) {
                hosts.push(h.clone_dto());
            }
        }
    }
    if hosts.is_empty() {
        bail!("none of its hosts exist any more");
    }
    if hosts.len() as u32 > job.max_hosts {
        bail!("it reaches {} hosts, more than its limit of {}", hosts.len(), job.max_hosts);
    }
    let mut routes = BTreeMap::new();
    for h in &hosts {
        routes.insert(h.id.clone(), store.engine.host_route(h.id.clone())?.join(">"));
    }
    let core = myterm_core::sha256::hex(format!("myterm-job-v1\n{command}\n{}\n{}", job.schedule.trim(), job.runner).as_bytes());
    Ok(Resolved { command, schedule, hosts, routes, core })
}

// ------------------------------------------------------------ the runner's own files

pub fn runner_home() -> PathBuf {
    if let Ok(d) = std::env::var("MYTERM_RUNNER_HOME") {
        return PathBuf::from(d);
    }
    let base = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".local/share"));
    base.join("myterm-runner")
}

fn read_json(name: &str) -> Map<String, Value> {
    fs::read_to_string(runner_home().join(name))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_json(name: &str, m: &Map<String, Value>) -> Result<()> {
    let dir = runner_home();
    fs::create_dir_all(&dir)?;
    write_private(&dir.join(name), serde_json::to_string_pretty(&Value::Object(m.clone()))?.as_bytes())
}

/// Serialises writers of approvals.json (approve and revoke commands).
fn lock_approvals() -> Result<fs::File> {
    let dir = runner_home();
    fs::create_dir_all(&dir)?;
    let f = fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("approvals.lock"))?;
    use std::os::fd::AsRawFd;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        bail!("couldn't lock the approvals file");
    }
    Ok(f)
}

/// Why a job can't run now, or None when its approval covers what would run.
pub fn approval_problem(job: &JobDto, r: &Resolved, at: i64) -> Option<String> {
    let approvals = read_json("approvals.json");
    let Some(a) = approvals.get(&job.id) else { return Some("needs approval on the runner".into()) };
    if a["core"].as_str() != Some(r.core.as_str()) {
        return Some("changed since it was approved: approve it again".into());
    }
    let (from, until) = (a["approved_at"].as_i64().unwrap_or(0), a["expires_at"].as_i64().unwrap_or(0));
    if until - from > r.schedule.max_approval() {
        return Some("its approval is longer than allowed: approve it again".into());
    }
    if until <= at {
        return Some(format!("its approval expired on {}", fmt(until)));
    }
    let approved = a["hosts"].as_object().cloned().unwrap_or_default();
    let mut missing = Vec::new();
    for h in &r.hosts {
        if approved.get(&h.id).and_then(Value::as_str) != r.routes.get(&h.id).map(String::as_str) {
            missing.push(label(h));
        }
    }
    if !missing.is_empty() {
        return Some(format!("not approved for {} (new or changed hosts): approve it again", missing.join(", ")));
    }
    None
}

fn label(h: &HostDto) -> String {
    if h.label.is_empty() { h.address.clone() } else { h.label.clone() }
}

// ------------------------------------------------------------ runner: one pass

/// A run's result, as stored in the job's ring (and shown by `jobs runs`).
fn run_record(job: &JobDto, status: &str, reason: &str, started: i64, ended: i64, hosts: Vec<Value>) -> String {
    json!({
        "v": 1, "job": job.id, "name": job.name, "status": status, "reason": reason,
        "started": started, "ended": ended, "hosts": hosts,
    })
    .to_string()
}

fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &s[start..])
}

pub struct Runner {
    /// Shared with `run::run` while a job runs; ours alone (for sync) between runs.
    pub store: Arc<Store>,
    pub state: Map<String, Value>,
    pub me: String,
}

/// How long a "run now" request stays good (seconds).
const RUN_NOW_FRESH: i64 = 15 * 60;

impl Runner {
    fn st(&mut self, job: &str) -> &mut Map<String, Value> {
        let e = self.state.entry(job.to_string()).or_insert_with(|| json!({}));
        if !e.is_object() {
            *e = json!({});
        }
        e.as_object_mut().unwrap()
    }

    fn record(&mut self, job: &JobDto, data: String, status: &str, detail: &str) -> Result<()> {
        let slot = {
            let s = self.st(&job.id);
            let n = s.get("slot").and_then(Value::as_u64).unwrap_or(0) as u32;
            s.insert("slot".into(), json!((n + 1) % JOB_RUN_SLOTS));
            s.insert("last_status".into(), json!(status));
            n
        };
        self.store.engine.put_job_run(job.id.clone(), slot, data)?;
        self.store.engine.audit_job(false, job.name.clone(), format!("{status}: {detail}"));
        eprintln!("[{}] {}: {status} {detail}", fmt(now()), job.name);
        Ok(())
    }

    /// Runs every job that's due. Returns whether anything changed.
    pub async fn tick(&mut self) -> Result<bool> {
        let t = now();
        let mut changed = false;
        // Approvals made since the last pass go in this runner's audit log.
        for (id, a) in read_json("approvals.json") {
            let at = a["approved_at"].as_i64().unwrap_or(0);
            if self.st(&id).get("approval_logged").and_then(Value::as_i64) != Some(at) {
                self.store.engine.audit_job(true, a["name"].as_str().unwrap_or(&id).to_string(), format!("approved until {}", fmt(a["expires_at"].as_i64().unwrap_or(0))));
                self.st(&id).insert("approval_logged".into(), json!(at));
                changed = true;
            }
        }
        let jobs: Vec<JobDto> = self.store.engine.list_jobs().into_iter().filter(|j| j.runner == self.me).collect();
        for job in jobs {
            changed |= self.one(job, t).await?;
        }
        Ok(changed)
    }

    async fn one(&mut self, job: JobDto, t: i64) -> Result<bool> {
        let schedule = match Schedule::parse(&job.schedule) {
            Ok(s) => s,
            Err(e) => {
                if self.st(&job.id).get("bad").and_then(Value::as_str) != Some(job.schedule.as_str()) {
                    eprintln!("{}: {e}", job.name);
                    self.st(&job.id).insert("bad".into(), json!(job.schedule));
                }
                return Ok(false);
            }
        };
        let (due, by_hand) = {
            let s = self.st(&job.id);
            let seen = s.get("run_now_seen").and_then(Value::as_u64).unwrap_or(0);
            // A request is honoured once, and only while fresh (not one a
            // restarted runner finds from days ago).
            let by_hand = job.run_now > seen && job.enabled && t - job.run_now as i64 <= RUN_NOW_FRESH;
            if !s.contains_key("next") {
                // First sight of this job: repeating jobs start from now, a
                // one-off keeps its time (it may already be past).
                let first = match schedule {
                    Schedule::Once(at) => at,
                    _ => schedule.next_after(t).unwrap_or(0),
                };
                s.insert("next".into(), json!(first));
            }
            (s["next"].as_i64().unwrap_or(0), by_hand)
        };
        if by_hand {
            self.st(&job.id).insert("run_now_seen".into(), json!(job.run_now));
        }
        let scheduled = job.enabled && due > 0 && due <= t;
        let mut changed = false;
        if scheduled || by_hand {
            changed = true;
            if scheduled && t - due > LATE_LIMIT && !by_hand {
                let data = run_record(&job, "missed", "the runner was off or locked at the time", due, t, vec![]);
                self.record(&job, data, "missed", &format!("due {}", fmt(due)))?;
            } else {
                self.run(&job, t).await?;
            }
            if scheduled {
                let next = schedule.next_after(t.max(due)).unwrap_or(0);
                self.st(&job.id).insert("next".into(), json!(next));
            }
        }
        // The next run time, for the apps (0 when disabled or finished).
        let shown = if job.enabled { self.st(&job.id).get("next").and_then(Value::as_i64).unwrap_or(0).max(0) as u64 } else { 0 };
        if shown != job.next_run {
            self.store.engine.set_job_next_run(job.id.clone(), shown)?;
            changed = true;
        }
        Ok(changed)
    }

    async fn run(&mut self, job: &JobDto, t: i64) -> Result<()> {
        let r = match resolve(&self.store, job) {
            Ok(r) => r,
            Err(e) => {
                let data = run_record(job, "not_run", &e.to_string(), t, t, vec![]);
                return self.record(job, data, "not_run", &e.to_string());
            }
        };
        if let Some(why) = approval_problem(job, &r, t) {
            let status = if why.contains("expired") { "approval_expired" } else { "needs_approval" };
            let data = run_record(job, status, &why, t, t, vec![]);
            self.notify(job, status, &why, &[]);
            return self.record(job, data, status, &why);
        }
        let outcomes = crate::run::run(self.store.clone(), r.hosts.iter().map(|h| h.clone_dto()).collect(), r.command.clone(), job.parallel as usize, job.timeout_s as u64, false).await;
        let ended = now();
        let failed: Vec<String> = outcomes.iter().filter(|o| o.error.is_some() || o.code != Some(0)).map(|o| o.host.clone()).collect();
        let status = if failed.is_empty() { "ok" } else if failed.len() == outcomes.len() { "failed" } else { "partial" };
        let hosts: Vec<Value> = outcomes
            .iter()
            .map(|o| json!({"host": o.host, "code": o.code, "error": o.error, "output": tail(&o.output, OUTPUT_TAIL)}))
            .collect();
        let data = run_record(job, status, "", t, ended, hosts);
        let detail = if failed.is_empty() { format!("{} hosts", outcomes.len()) } else { format!("failed on {}", failed.join(", ")) };
        self.notify(job, status, &detail, &failed);
        self.record(job, data, status, &detail)
    }

    /// Posts to the runner's webhook (job name, status and failed hosts; never output).
    fn notify(&self, job: &JobDto, status: &str, detail: &str, failed: &[String]) {
        let ok = status == "ok";
        if job.notify == "never" || (ok && job.notify != "always") {
            return;
        }
        let Some(url) = read_json("runner.json").get("webhook").and_then(Value::as_str).map(str::to_string) else { return };
        let title = format!("MyTerm job {}: {}", job.name, status.replace('_', " "));
        let result = if url.contains("/api/webhook/") {
            ureq::post(&url).timeout(Duration::from_secs(10)).send_json(json!({
                "title": title, "message": detail, "job": job.name, "status": status, "failed_hosts": failed,
            }))
        } else {
            ureq::post(&url)
                .timeout(Duration::from_secs(10))
                .set("Title", &title)
                .set("Tags", if ok { "white_check_mark" } else { "warning" })
                .send_string(detail)
        };
        if let Err(e) = result {
            eprintln!("(alert to the webhook failed: {e})");
        }
    }
}

// ------------------------------------------------------------ printing

pub fn last_run(store: &Store, job_id: &str) -> Option<Value> {
    store
        .engine
        .list_job_runs(job_id.to_string())
        .into_iter()
        .filter_map(|r: JobRunDto| serde_json::from_str::<Value>(&r.data).ok())
        .max_by_key(|v| v["started"].as_i64().unwrap_or(0))
}

pub fn print_runs(store: &Store, job: &JobDto, verbose: bool) {
    let mut runs: Vec<Value> = store.engine.list_job_runs(job.id.clone()).into_iter().filter_map(|r| serde_json::from_str(&r.data).ok()).collect();
    runs.sort_by_key(|v| -v["started"].as_i64().unwrap_or(0));
    if runs.is_empty() {
        println!("No runs yet.");
        return;
    }
    for v in runs {
        let (st, en) = (v["started"].as_i64().unwrap_or(0), v["ended"].as_i64().unwrap_or(0));
        let reason = v["reason"].as_str().unwrap_or("");
        println!("{}  {:<16} {}s{}", fmt(st), v["status"].as_str().unwrap_or("?"), (en - st).max(0), if reason.is_empty() { String::new() } else { format!("  {reason}") });
        if verbose {
            for h in v["hosts"].as_array().cloned().unwrap_or_default() {
                let status = match (h["error"].as_str(), h["code"].as_u64()) {
                    (Some(e), _) => format!("error: {e}"),
                    (None, Some(c)) => format!("exit {c}"),
                    _ => "no exit status".into(),
                };
                println!("  ── {} ({status}) ──", h["host"].as_str().unwrap_or("?"));
                for line in h["output"].as_str().unwrap_or("").lines() {
                    println!("  {line}");
                }
            }
        }
    }
}

/// Approves a job on this runner (from the runner's own command line).
pub fn approve(store: &Store, job: &JobDto, for_secs: Option<i64>, yes: bool) -> Result<()> {
    let r = resolve(store, job)?;
    let max = r.schedule.max_approval();
    let secs = for_secs.unwrap_or(max);
    if secs > max {
        bail!("{} jobs can be approved for at most {}", if r.schedule.repeating() { "repeating" } else { "one-off" }, if r.schedule.repeating() { "365 days" } else { "96 hours" });
    }
    println!("Job:      {}", job.name);
    println!("Schedule: {}", r.schedule.describe());
    println!("Command:  {}", r.command.lines().collect::<Vec<_>>().join("\n          "));
    println!("Hosts ({}):", r.hosts.len());
    for h in &r.hosts {
        let auth = if h.use_certificate == Some(true) || store.engine.host_has_credential(h.id.clone()) { "" } else { "  (no certificate or stored key: it will fail)" };
        println!("  {:<24} {}{auth}", label(h), r.routes[&h.id]);
    }
    let until = now() + secs;
    println!("Approved until: {}", fmt(until));
    if !yes && !crate::prompt::yes("Approve this job to run on this runner?", false)? {
        println!("Not approved.");
        return Ok(());
    }
    let _lock = lock_approvals()?;
    let mut all = read_json("approvals.json");
    let hosts: Map<String, Value> = r.routes.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    all.insert(
        job.id.clone(),
        json!({"name": job.name, "core": r.core, "hosts": hosts, "approved_at": now(), "expires_at": until, "by": "runner"}),
    );
    write_json("approvals.json", &all)?;
    println!("Approved. The runner picks it up at its next pass (within a minute).");
    Ok(())
}

pub fn revoke(job_id: &str) -> Result<bool> {
    let _lock = lock_approvals()?;
    let mut all = read_json("approvals.json");
    let had = all.remove(job_id).is_some();
    write_json("approvals.json", &all)?;
    Ok(had)
}

/// Approval state for `runner status`.
pub fn approval_summary(store: &Store, job: &JobDto) -> String {
    match resolve(store, job) {
        Err(e) => format!("can't run: {e}"),
        Ok(r) => match approval_problem(job, &r, now()) {
            Some(p) => p,
            None => {
                let until = read_json("approvals.json")[&job.id]["expires_at"].as_i64().unwrap_or(0);
                let left = until - now();
                let warn = if left < 86400 { "  ⚠ expires within a day" } else if left < 7 * 86400 { "  ⚠ expires within a week" } else if left < 30 * 86400 { "  expires within 30 days" } else { "" };
                format!("approved until {}{warn}", fmt(until))
            }
        },
    }
}

pub fn read_state() -> Map<String, Value> {
    read_json("runner-state.json")
}

pub fn write_state(m: &Map<String, Value>) -> Result<()> {
    write_json("runner-state.json", m)
}

pub fn set_webhook(url: Option<String>) -> Result<()> {
    let mut cfg = read_json("runner.json");
    match url {
        Some(u) => {
            cfg.insert("webhook".into(), json!(u));
        }
        None => {
            cfg.remove("webhook");
        }
    }
    write_json("runner.json", &cfg)
}

pub fn webhook() -> Option<String> {
    read_json("runner.json").get("webhook").and_then(Value::as_str).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> i64 {
        DateTime::parse_from_rfc3339(s).unwrap().timestamp()
    }

    #[test]
    fn once_and_cron_schedules() {
        let s = Schedule::parse("once:2026-12-25T03:00:00Z").unwrap();
        assert!(!s.repeating());
        assert_eq!(s.max_approval(), 96 * 3600);
        assert_eq!(s.next_after(at("2026-12-24T00:00:00Z")), Some(at("2026-12-25T03:00:00Z")));
        assert_eq!(s.next_after(at("2026-12-26T00:00:00Z")), None);

        let c = Schedule::parse("cron:CRON_TZ=Europe/London 15 3 * * 0").unwrap();
        assert!(c.repeating());
        assert_eq!(c.max_approval(), 365 * 86400);
        // Thursday 24 Dec 2026 -> Sunday 27 Dec, 03:15 London (= UTC in winter).
        assert_eq!(c.next_after(at("2026-12-24T12:00:00Z")), Some(at("2026-12-27T03:15:00Z")));
        // In summer London is UTC+1.
        assert_eq!(c.next_after(at("2027-06-01T00:00:00Z")), Some(at("2027-06-06T02:15:00Z")));
    }

    #[test]
    fn daylight_saving_days() {
        // 01:30 London doesn't exist on 28 Mar 2027 (clocks go 01:00 -> 02:00).
        let c = Schedule::parse("cron:CRON_TZ=Europe/London 30 1 * * *").unwrap();
        let next = c.next_after(at("2027-03-27T12:00:00Z")).unwrap();
        assert!(next >= at("2027-03-28T00:00:00Z"));
        assert_ne!(next, at("2027-03-28T01:30:00Z"));
        // Every day still has a run.
        let after = c.next_after(next).unwrap();
        assert!(after - next <= 25 * 3600 && after - next >= 23 * 3600, "{}", after - next);
    }

    #[test]
    fn bad_schedules() {
        for s in ["", "daily", "cron:1 2 3", "cron:0 0 0 * * *", "cron:CRON_TZ=Mars/Base 0 3 * * *", "once:tomorrow"] {
            assert!(Schedule::parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn local_times_and_durations() {
        assert_eq!(once_schedule("2026-12-25 03:00", "Europe/London").unwrap(), "once:2026-12-25T03:00:00+00:00");
        assert_eq!(once_schedule("2027-07-01 09:30", "Europe/London").unwrap(), "once:2027-07-01T09:30:00+01:00");
        assert!(once_schedule("2027-03-28 01:30", "Europe/London").is_err());
        assert_eq!(parse_duration("96h").unwrap(), 96 * 3600);
        assert_eq!(parse_duration("30d").unwrap(), 30 * 86400);
        assert!(parse_duration("soon").is_err());
        assert_eq!(tail("abcdef", 3), "…def");
    }
}
