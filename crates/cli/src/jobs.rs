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
    // The same plan the phone shows and signs (crates/ffi plan_job).
    let plan = store.engine.plan_job(job.clone())?;
    let schedule = Schedule::parse(&job.schedule)?;
    let all = store.engine.list_hosts();
    let hosts: Vec<HostDto> = plan.hosts.iter().filter_map(|p| all.iter().find(|h| h.id == p.id).map(|h| h.clone_dto())).collect();
    let routes = plan.hosts.iter().map(|h| (h.id.clone(), h.route.clone())).collect();
    Ok(Resolved { command: plan.command, schedule, hosts, routes, core: plan.core })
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
/// Checks an approval (from `effective_approval`) against what would run.
pub fn approval_problem(approval: Option<&Value>, r: &Resolved, at: i64) -> Option<String> {
    approval_problem_in(approval, r, at)
}

/// Checks an ECDSA P-256 signature (DER, as Android's Keystore makes it;
/// high-S accepted) by a SEC1 public key.
pub fn verify_p256(public_sec1: &[u8], msg: &[u8], der: &[u8]) -> bool {
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::{Signature, VerifyingKey};
    let Ok(key) = VerifyingKey::from_sec1_bytes(public_sec1) else { return false };
    let Ok(sig) = Signature::from_der(der) else { return false };
    let sig = sig.normalize_s().unwrap_or(sig);
    key.verify(msg, &sig).is_ok()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// How far ahead of the runner's clock an approval may be dated.
const CLOCK_SKEW: i64 = 300;

/// The approval that applies to a job on this runner, with a note when a
/// phone approval was set aside (and why). `devices` is the vault's device
/// list (None before it has been fetched: phone approvals wait).
pub fn effective_approval(store: &Store, job: &JobDto, me: &str, devices: Option<&[String]>, now: i64) -> (Option<Value>, Option<String>) {
    let (phone, withdrawn) = store.engine.job_approval(job.id.clone());
    let rev = read_json("revocations.json").get(&job.id).cloned().unwrap_or_default();
    let revoked_here = rev.as_i64().or_else(|| rev["at"].as_i64()).unwrap_or(0);
    // The signed approval synced when it was revoked here never counts again
    // (even if the phone's clock dated it after the revoke).
    let revoked_sigs: Vec<String> = rev["sigs"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let revoked = withdrawn.max(revoked_here);
    let local = read_json("approvals.json").get(&job.id).cloned().filter(|a| a["approved_at"].as_i64().unwrap_or(0) > revoked);
    let (phone, note) = match phone {
        None => (None, None),
        Some(v) if v["sig"].as_str().is_some_and(|sig| revoked_sigs.iter().any(|x| x == sig)) => (None, None),
        Some(v) => match check_phone_approval(&v, job, me, devices, revoked, now) {
            Ok(a) => (a, None),
            Err(why) => (None, Some(why)),
        },
    };
    let at = |a: &Option<Value>| a.as_ref().and_then(|v| v["approved_at"].as_i64()).unwrap_or(i64::MIN);
    let best = if at(&phone) > at(&local) { phone } else { local };
    let note = if best.is_some() { None } else { note };
    (best, note)
}

/// Ok(None) for a withdrawn approval; Err for one that doesn't count.
fn check_phone_approval(v: &Value, job: &JobDto, me: &str, devices: Option<&[String]>, revoked: i64, now: i64) -> std::result::Result<Option<Value>, String> {
    let approved_at = v["approved_at"].as_i64().unwrap_or(0);
    if approved_at <= revoked {
        return Ok(None);
    }
    let approver = v["approver"].as_str().unwrap_or_default();
    let trusted = read_json("trusted-approvers.json");
    let Some(pin) = trusted.get(approver) else {
        return Err("approved on a device this runner doesn't trust yet: run `myterm runner trust` on the runner".into());
    };
    let name = pin["name"].as_str().unwrap_or("a phone").to_string();
    if v["runner"].as_str() != Some(me) || v["job"].as_str() != Some(job.id.as_str()) {
        return Err(format!("the approval from {name} is for another runner or job"));
    }
    match devices {
        None => return Err("waiting to check the vault's devices".into()),
        Some(d) if !d.iter().any(|x| x == approver) => return Err(format!("approved on {name}, which is no longer one of the vault's devices")),
        _ => {}
    }
    let public = pin["public"].as_str().and_then(unhex).unwrap_or_default();
    let sig = v["sig"].as_str().and_then(unhex).unwrap_or_default();
    let Some(msg) = myterm_ffi::api::job_approval_message_of(v) else { return Err("malformed approval".into()) };
    if !verify_p256(&public, &msg, &sig) {
        return Err(format!("the approval's signature isn't {name}'s trusted key (a new key needs `myterm runner trust`)"));
    }
    if approved_at > now + CLOCK_SKEW {
        return Err(format!("the approval from {name} is dated in the future (check the phone's clock)"));
    }
    let mut a = v.clone();
    a["by"] = json!(format!("{name} (phone)"));
    Ok(Some(a))
}

fn approval_problem_in(a: Option<&Value>, r: &Resolved, at: i64) -> Option<String> {
    let Some(a) = a else { return Some("needs approval on the runner".into()) };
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
    /// The vault's device ids, from the last sync (phone approvals from
    /// devices that were removed don't count; None = not fetched yet).
    pub devices: Option<Vec<String>>,
}

#[derive(Debug, PartialEq)]
pub enum Plan {
    Nothing,
    Run,
    /// Due at this time but too late to run now.
    Missed(i64),
}

/// What a job's runner does at time `t`, advancing its state (next run,
/// "run now" seen) as if it's done.
pub fn plan(s: &mut Map<String, Value>, job: &JobDto, schedule: &Schedule, t: i64) -> Plan {
    let seen = s.get("run_now_seen").and_then(Value::as_u64).unwrap_or(0);
    // A request is honoured once, and only while fresh (not one a restarted
    // runner finds from days ago).
    let by_hand = job.run_now > seen && job.enabled && t - job.run_now as i64 <= RUN_NOW_FRESH;
    if job.run_now > seen {
        s.insert("run_now_seen".into(), json!(job.run_now));
    }
    if !s.contains_key("next") {
        // First sight of this job: repeating jobs start from now, a one-off
        // keeps its time (it may already be past).
        let first = match schedule {
            Schedule::Once(at) => *at,
            _ => schedule.next_after(t).unwrap_or(0),
        };
        s.insert("next".into(), json!(first));
    }
    let due = s["next"].as_i64().unwrap_or(0);
    let scheduled = job.enabled && due > 0 && due <= t;
    if scheduled {
        // A one-off's next_after is None: 0, so it never runs again.
        s.insert("next".into(), json!(schedule.next_after(t.max(due)).unwrap_or(0)));
    }
    match (scheduled, by_hand) {
        (_, true) => Plan::Run,
        (true, false) if t - due > LATE_LIMIT => Plan::Missed(due),
        (true, false) => Plan::Run,
        _ => Plan::Nothing,
    }
}

/// Holds runner.lock while a runner runs, so two can't share a folder.
pub fn lock_runner() -> Result<fs::File> {
    let dir = runner_home();
    fs::create_dir_all(&dir)?;
    let f = fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("runner.lock"))?;
    use std::os::fd::AsRawFd;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("a runner is already running from {} (in tmux, or as the systemd service?)", dir.display());
    }
    Ok(f)
}

/// Whether a runner is running from this folder now.
pub fn runner_running() -> bool {
    match lock_runner() {
        Ok(_) => false, // dropped: unlocked again
        Err(_) => runner_home().join("runner.lock").exists(),
    }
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
        let jobs: Vec<JobDto> = self.store.engine.list_jobs().into_iter().filter(|j| j.runner == self.me).collect();
        for job in &jobs {
            // New approvals go in this runner's audit log, and each job's
            // state goes to the apps.
            let (approval, _) = effective_approval(&self.store, job, &self.me, self.devices.as_deref(), t);
            if let Some(a) = &approval {
                let at = a["approved_at"].as_i64().unwrap_or(0);
                if self.st(&job.id).get("approval_logged").and_then(Value::as_i64) != Some(at) {
                    let by = a["by"].as_str().unwrap_or("runner").to_string();
                    self.store.engine.audit_job(true, job.name.clone(), format!("approved until {} by {by}", fmt(a["expires_at"].as_i64().unwrap_or(0))));
                    self.st(&job.id).insert("approval_logged".into(), json!(at));
                    changed = true;
                }
            }
            let status = status_of(&self.store, job, &self.me, self.devices.as_deref(), t).to_string();
            if self.store.engine.job_status(job.id.clone()) != status {
                self.store.engine.set_job_status(job.id.clone(), status)?;
                changed = true;
            }
        }
        for job in jobs {
            let name = job.name.clone();
            match self.one(job, t).await {
                Ok(c) => changed |= c,
                Err(e) => {
                    eprintln!("[{}] {name}: {e:#}", fmt(now()));
                    changed = true;
                }
            }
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
        let action = plan(self.st(&job.id), &job, &schedule, t);
        let mut changed = false;
        if action != Plan::Nothing {
            changed = true;
            // The advanced state is on disk before anything runs: a runner
            // killed mid-run misses that run rather than repeating it.
            write_state(&self.state)?;
            match action {
                Plan::Missed(due) => {
                    let data = run_record(&job, "missed", "the runner was off or locked at the time", due, t, vec![]);
                    self.record(&job, data, "missed", &format!("due {}", fmt(due)))?;
                }
                _ => self.run(&job, t).await?,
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
        let (approval, note) = effective_approval(&self.store, job, &self.me, self.devices.as_deref(), t);
        if let Some(mut why) = approval_problem(approval.as_ref(), &r, t) {
            if let Some(n) = note {
                why = format!("{why} ({n})");
            }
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
    let mut rev = read_json("revocations.json");
    if rev.remove(&job.id).is_some() {
        write_json("revocations.json", &rev)?;
    }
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

/// Withdraws every approval of a job on this runner, including a signed
/// one from a phone that's still synced (until approved again).
pub fn revoke(store: &Store, job_id: &str) -> Result<bool> {
    let _lock = lock_approvals()?;
    let mut all = read_json("approvals.json");
    let mut had = all.remove(job_id).is_some();
    write_json("approvals.json", &all)?;
    let mut rev = read_json("revocations.json");
    let mut sigs: Vec<Value> = rev.get(job_id).and_then(|v| v["sigs"].as_array().cloned()).unwrap_or_default();
    if let (Some(v), _) = store.engine.job_approval(job_id.to_string()) {
        if let Some(sig) = v["sig"].as_str() {
            had = true;
            if !sigs.iter().any(|x| x.as_str() == Some(sig)) {
                sigs.push(json!(sig));
            }
        }
    }
    rev.insert(job_id.to_string(), json!({"at": now(), "sigs": sigs}));
    write_json("revocations.json", &rev)?;
    Ok(had)
}

/// A job's state for the apps and `runner status`: state (approved,
/// needs_approval, approval_expired, cant_run), detail, until, by.
pub fn status_of(store: &Store, job: &JobDto, me: &str, devices: Option<&[String]>, t: i64) -> Value {
    let r = match resolve(store, job) {
        Ok(r) => r,
        Err(e) => return json!({"state": "cant_run", "detail": format!("can't run: {e}")}),
    };
    let (approval, note) = effective_approval(store, job, me, devices, t);
    match approval_problem(approval.as_ref(), &r, t) {
        Some(p) => {
            let state = if p.contains("expired") { "approval_expired" } else { "needs_approval" };
            let detail = match note {
                Some(n) => format!("{p} ({n})"),
                None => p,
            };
            json!({"state": state, "detail": detail})
        }
        None => {
            let a = approval.unwrap_or_default();
            json!({"state": "approved", "until": a["expires_at"], "by": a["by"].as_str().unwrap_or("runner")})
        }
    }
}

/// Approval state for `runner status`.
pub fn approval_summary(store: &Store, job: &JobDto, me: &str, devices: Option<&[String]>) -> String {
    let v = status_of(store, job, me, devices, now());
    if v["state"] != "approved" {
        return v["detail"].as_str().unwrap_or("").to_string();
    }
    let until = v["until"].as_i64().unwrap_or(0);
    let left = until - now();
    let warn = if left < 86400 { "  ⚠ expires within a day" } else if left < 7 * 86400 { "  ⚠ expires within a week" } else if left < 30 * 86400 { "  expires within 30 days" } else { "" };
    format!("approved until {} by {}{warn}", fmt(until), v["by"].as_str().unwrap_or("runner"))
}

/// Pins approval keys (from the synced list) after you compare their
/// fingerprints. `only`: a device id prefix or name to limit it to.
pub fn trust(store: &Store, only: Option<&str>) -> Result<()> {
    let mut pinned = read_json("trusted-approvers.json");
    let keys: Vec<_> = store
        .engine
        .list_approval_keys()
        .into_iter()
        .filter(|k| only.is_none_or(|o| k.device_id.starts_with(o) || k.name.to_lowercase().contains(&o.to_lowercase())))
        .collect();
    if keys.is_empty() {
        println!("No approval keys to trust{}. On the phone: Jobs, then the key button, then Create approval key; then sync.", only.map(|o| format!(" matching {o}")).unwrap_or_default());
        return Ok(());
    }
    for k in keys {
        let public = myterm_core::sha256::hex(&k.public_sec1);
        let current = pinned.get(&k.device_id).and_then(|p| p["public"].as_str()).map(str::to_string);
        if current.as_deref() == Some(public.as_str()) {
            println!("{} ({}): trusted, {}", k.name, &k.device_id[..8.min(k.device_id.len())], k.fingerprint);
            continue;
        }
        println!();
        if current.is_some() {
            println!("⚠ {} has a NEW approval key (made again, or its fingerprints changed). Approvals signed with the old one stop counting.", k.name);
        }
        println!("Device:      {} ({})", k.name, k.device_id);
        println!("Key:         ECDSA P-256 in {}", if k.protection.is_empty() { "the phone's keystore" } else { k.protection.as_str() });
        println!("Fingerprint: {}", k.fingerprint);
        println!("Compare it with the phone: Jobs, then the key button.");
        if !crate::prompt::yes("Trust approvals signed by this key on this runner?", false)? {
            println!("Not trusted.");
            continue;
        }
        let _lock = lock_approvals()?;
        pinned.insert(k.device_id.clone(), json!({"public": public, "name": k.name, "fingerprint": k.fingerprint, "pinned_at": now()}));
        write_json("trusted-approvers.json", &pinned)?;
        println!("Trusted. Jobs approved on {} now run here.", k.name);
    }
    Ok(())
}

/// Stops trusting a device's approval key.
pub fn untrust(device: &str) -> Result<bool> {
    let _lock = lock_approvals()?;
    let mut pinned = read_json("trusted-approvers.json");
    let id = pinned.iter().find(|(id, p)| id.starts_with(device) || p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(device))).map(|(id, _)| id.clone());
    let Some(id) = id else { return Ok(false) };
    pinned.remove(&id);
    write_json("trusted-approvers.json", &pinned)?;
    Ok(true)
}

/// The pinned approvers: (device id, name, fingerprint).
pub fn trusted() -> Vec<(String, String, String)> {
    read_json("trusted-approvers.json")
        .iter()
        .map(|(id, p)| (id.clone(), p["name"].as_str().unwrap_or("").to_string(), p["fingerprint"].as_str().unwrap_or("").to_string()))
        .collect()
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

    fn host(id: &str) -> HostDto {
        HostDto {
            id: id.into(),
            label: id.into(),
            address: "10.0.0.1".into(),
            port: None,
            username: "ops".into(),
            group_id: None,
            credential_id: None,
            hardware_key_id: None,
            tags: vec![],
            os: None,
            keybar_profile_id: None,
            hardware_keys_only: None,
            sync_history: None,
            jump_chain: vec![],
            use_certificate: Some(true),
            persistent: None,
            health_card: None,
        }
    }

    fn resolved(schedule: &str, core: &str, routes: &[(&str, &str)]) -> Resolved {
        Resolved {
            command: "uptime".into(),
            schedule: Schedule::parse(schedule).unwrap(),
            hosts: routes.iter().map(|(id, _)| host(id)).collect(),
            routes: routes.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            core: core.into(),
        }
    }

    #[test]
    fn phone_approvals_are_checked_on_the_runner() {
        use p256::ecdsa::signature::Signer;
        use p256::ecdsa::{Signature, SigningKey};
        let dir = std::env::temp_dir().join(format!("myterm-runner-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("MYTERM_RUNNER_HOME", &dir);
        let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let public = key.verifying_key().to_encoded_point(false).as_bytes().to_vec();
        let mut pins = Map::new();
        pins.insert("phone1".into(), json!({"public": myterm_core::sha256::hex(&public), "name": "Pixel"}));
        write_json("trusted-approvers.json", &pins).unwrap();
        let t = 1_800_000_000i64;
        let signed = |approver: &str, runner: &str, at: i64, k: &SigningKey| {
            let mut v = json!({"job": "job1", "runner": runner, "core": "c1", "hosts": {"a": "ops@10.0.0.1:22"}, "approved_at": at, "expires_at": at + 3600, "approver": approver});
            let msg = myterm_ffi::api::job_approval_message_of(&v).unwrap();
            let sig: Signature = k.sign(&msg);
            v["sig"] = json!(myterm_core::sha256::hex(sig.to_der().as_bytes()));
            v
        };
        let job = JobDto { id: "job1".into(), ..Default::default() };
        let devices = vec!["phone1".to_string(), "runner1".to_string()];
        let ok = |v: &Value, d: Option<&[String]>, revoked: i64| check_phone_approval(v, &job, "runner1", d, revoked, t);

        let good = signed("phone1", "runner1", t - 10, &key);
        assert_eq!(ok(&good, Some(&devices), 0).unwrap().unwrap()["by"], json!("Pixel (phone)"));
        // Withdrawn after it was made.
        assert!(ok(&good, Some(&devices), t - 5).unwrap().is_none());
        // Device list not fetched yet, or the phone was removed from the vault.
        assert!(ok(&good, None, 0).unwrap_err().contains("waiting"));
        assert!(ok(&good, Some(&["runner1".to_string()]), 0).unwrap_err().contains("no longer"));
        // For another runner.
        assert!(ok(&signed("phone1", "runner2", t - 10, &key), Some(&devices), 0).unwrap_err().contains("another runner"));
        // Dated too far ahead of the runner's clock.
        assert!(ok(&signed("phone1", "runner1", t + 3600, &key), Some(&devices), 0).unwrap_err().contains("future"));
        assert!(ok(&signed("phone1", "runner1", t + 60, &key), Some(&devices), 0).is_ok());
        // An untrusted device, or a key that isn't the pinned one.
        assert!(ok(&signed("phone2", "runner1", t - 10, &key), Some(&devices), 0).unwrap_err().contains("doesn't trust"));
        let other = SigningKey::from_slice(&[9u8; 32]).unwrap();
        assert!(ok(&signed("phone1", "runner1", t - 10, &other), Some(&devices), 0).unwrap_err().contains("trusted key"));
        // Anything edited after signing.
        let mut edited = good.clone();
        edited["hosts"] = json!({"a": "ops@10.0.0.1:22", "b": "ops@10.0.0.2:22"});
        assert!(ok(&edited, Some(&devices), 0).unwrap_err().contains("trusted key"));
        let mut longer = good.clone();
        longer["expires_at"] = json!(t + 999_999);
        assert!(ok(&longer, Some(&devices), 0).unwrap_err().contains("trusted key"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn schedules_the_apps_make() {
        // Dart's toIso8601String has milliseconds.
        let s = Schedule::parse("once:2026-12-27T03:00:00.000Z").unwrap();
        assert_eq!(s.next_after(at("2026-12-26T00:00:00Z")), Some(at("2026-12-27T03:00:00Z")));
        for c in ["cron:CRON_TZ=Europe/London 15 3 * * 0", "cron:CRON_TZ=UTC 0 4 * * *", "cron:CRON_TZ=Asia/Tokyo 30 12 28 * *"] {
            assert!(Schedule::parse(c).unwrap().repeating(), "{c}");
        }
        let w = Schedule::parse("cron:CRON_TZ=Europe/London 15 3 * * 0").unwrap();
        assert_eq!(w.next_after(at("2026-12-24T12:00:00Z")), Some(at("2026-12-27T03:15:00Z")));
    }

    #[test]
    fn phone_signatures_check_out() {
        // Made with: openssl dgst -sha256 -sign (DER, as Android's Keystore signs).
        let public = unhex("04857d3c768c561c31e4b5e1216a532fcba850118ab2b76b2640cbf80311c5e8073720a6ad18d4a5822c4ae8bd79f721d0175f62112eff9f6c741d14d113ec9bcc").unwrap();
        let low = unhex("304402207f714e1dd683c9d6983344c490f0f0306bf85f501ab397a75ecfd66f0b6190bd02202eccbd0a3b58bcbb27fc433a7f28b4f6611fdb4cd4c0e30526fff802c2b87cd0").unwrap();
        let high = unhex("304502207f714e1dd683c9d6983344c490f0f0306bf85f501ab397a75ecfd66f0b6190bd022100d13342f4c4a74345d803bcc580d74b095bc71f60d256bb7fccb9d2c039aaa881").unwrap();
        let msg = b"myterm test message";
        assert!(verify_p256(&public, msg, &low));
        assert!(verify_p256(&public, msg, &high), "Android doesn't normalise S");
        assert!(!verify_p256(&public, b"myterm test messagE", &low));
        let mut other = public.clone();
        other[64] ^= 1;
        assert!(!verify_p256(&other, msg, &low));
        assert!(!verify_p256(&public, msg, b"not a signature"));
        assert!(!verify_p256(&[], msg, &low));
    }

    #[test]
    fn approval_messages_bind_every_field() {
        let hosts: BTreeMap<String, String> = [("a".to_string(), "ops@10.0.0.1:22".to_string())].into();
        let m = myterm_ffi::api::job_approval_message("job1", "runner1", "core1", &hosts, 100, 200);
        let v = json!({"job": "job1", "runner": "runner1", "core": "core1", "hosts": {"a": "ops@10.0.0.1:22"}, "approved_at": 100, "expires_at": 200, "name": "ignored"});
        assert_eq!(myterm_ffi::api::job_approval_message_of(&v).unwrap(), m);
        for (k, val) in [("job", json!("job2")), ("runner", json!("r2")), ("core", json!("c2")), ("approved_at", json!(101)), ("expires_at", json!(201)), ("hosts", json!({"a": "ops@10.0.0.9:22"}))] {
            let mut w = v.clone();
            w[k] = val;
            assert_ne!(myterm_ffi::api::job_approval_message_of(&w).unwrap(), m, "{k}");
        }
        // Fields can't run into each other.
        let m2 = myterm_ffi::api::job_approval_message("job", "1runner1", "core1", &hosts, 100, 200);
        assert_ne!(m, m2);
        assert!(myterm_ffi::api::job_approval_message_of(&json!({"job": "x"})).is_none());
    }

    #[test]
    fn approvals_cover_exactly_what_was_approved() {
        let t = at("2026-12-24T12:00:00Z");
        let approval = |core: &str, from: i64, until: i64| json!({"core": core, "approved_at": from, "expires_at": until, "hosts": {"a": "ops@10.0.0.1:22"}});
        let r = resolved("cron:CRON_TZ=UTC 0 3 * * *", "c1", &[("a", "ops@10.0.0.1:22")]);
        assert_eq!(approval_problem_in(Some(&approval("c1", t, t + 86400)), &r, t), None);
        assert!(approval_problem_in(None, &r, t).unwrap().contains("needs approval"));
        // The command, schedule or runner changed.
        assert!(approval_problem_in(Some(&approval("c2", t, t + 86400)), &r, t).unwrap().contains("changed"));
        // Expired.
        assert!(approval_problem_in(Some(&approval("c1", t - 2 * 86400, t - 1)), &r, t).unwrap().contains("expired"));
        // Longer than allowed: 365 days repeating, 96 hours one-off.
        assert!(approval_problem_in(Some(&approval("c1", t, t + 366 * 86400)), &r, t).unwrap().contains("longer"));
        let once = resolved("once:2026-12-25T03:00:00Z", "c1", &[("a", "ops@10.0.0.1:22")]);
        assert!(approval_problem_in(Some(&approval("c1", t, t + 97 * 3600)), &once, t).unwrap().contains("longer"));
        assert_eq!(approval_problem_in(Some(&approval("c1", t, t + 96 * 3600)), &once, t), None);
        // A host's address (or jump path) changed, or a host was added.
        let moved = resolved("cron:CRON_TZ=UTC 0 3 * * *", "c1", &[("a", "ops@10.0.0.9:22")]);
        assert!(approval_problem_in(Some(&approval("c1", t, t + 86400)), &moved, t).unwrap().contains("a"));
        let added = resolved("cron:CRON_TZ=UTC 0 3 * * *", "c1", &[("a", "ops@10.0.0.1:22"), ("b", "ops@10.0.0.2:22")]);
        assert!(approval_problem_in(Some(&approval("c1", t, t + 86400)), &added, t).unwrap().contains("not approved for b"));
    }

    #[test]
    fn plans_runs_misses_and_run_now() {
        let job = |schedule: &str, run_now: u64| JobDto { schedule: schedule.into(), enabled: true, run_now, ..Default::default() };
        let daily = Schedule::parse("cron:CRON_TZ=UTC 0 3 * * *").unwrap();
        let j = job("cron:CRON_TZ=UTC 0 3 * * *", 0);

        // First sight: starts from now, nothing runs.
        let mut s = Map::new();
        let t = at("2026-12-24T12:00:00Z");
        assert_eq!(plan(&mut s, &j, &daily, t), Plan::Nothing);
        assert_eq!(s["next"], json!(at("2026-12-25T03:00:00Z")));
        // Due: runs, and moves to the next day.
        assert_eq!(plan(&mut s, &j, &daily, at("2026-12-25T03:00:20Z")), Plan::Run);
        assert_eq!(s["next"], json!(at("2026-12-26T03:00:00Z")));
        assert_eq!(plan(&mut s, &j, &daily, at("2026-12-25T03:01:00Z")), Plan::Nothing);
        // More than an hour late (runner was off): missed, once, then on schedule.
        assert_eq!(plan(&mut s, &j, &daily, at("2026-12-26T05:00:00Z")), Plan::Missed(at("2026-12-26T03:00:00Z")));
        assert_eq!(s["next"], json!(at("2026-12-27T03:00:00Z")));
        assert_eq!(plan(&mut s, &j, &daily, at("2026-12-26T05:00:30Z")), Plan::Nothing);
        // Disabled: never due.
        let off = JobDto { enabled: false, ..j.clone() };
        assert_eq!(plan(&mut s, &off, &daily, at("2026-12-27T03:00:10Z")), Plan::Nothing);

        // Run now: once per request, only while fresh.
        let t = at("2026-12-24T12:00:00Z");
        let mut s = Map::new();
        let asked = job("cron:CRON_TZ=UTC 0 3 * * *", (t - 30) as u64);
        assert_eq!(plan(&mut s, &asked, &daily, t), Plan::Run);
        assert_eq!(plan(&mut s, &asked, &daily, t + 20), Plan::Nothing);
        let mut s = Map::new();
        let stale = job("cron:CRON_TZ=UTC 0 3 * * *", (t - 3600) as u64);
        assert_eq!(plan(&mut s, &stale, &daily, t), Plan::Nothing);
        assert_eq!(plan(&mut s, &stale, &daily, t + 20), Plan::Nothing);

        // A one-off runs once, even when first seen a little late, and never again.
        let once = Schedule::parse("once:2026-12-24T12:00:00Z").unwrap();
        let o = job("once:2026-12-24T12:00:00Z", 0);
        let mut s = Map::new();
        assert_eq!(plan(&mut s, &o, &once, t + 40), Plan::Run);
        assert_eq!(s["next"], json!(0));
        assert_eq!(plan(&mut s, &o, &once, t + 3 * 86400), Plan::Nothing);
        // ...and one first seen hours late is missed, not run.
        let mut s = Map::new();
        assert_eq!(plan(&mut s, &o, &once, t + 2 * 3600), Plan::Missed(t));
    }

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
