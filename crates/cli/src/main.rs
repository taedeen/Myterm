//! `myterm`: MyTerm on the Linux command line.
//!
//! Another device on your vault: the same hosts, history, snippets, known
//! hosts and SSH certificates as the apps, through the same sync server.

mod import;
mod jobs;
mod keyholder;
mod picker;
mod prompt;
mod run;
mod store;
mod sync;
mod term;

use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};
use myterm_ffi::api::{HostDto, JobDto};
use serde_json::{json, Value};

use picker::CloneDto;
use store::{Scope, Store};

#[derive(Parser)]
#[command(name = "myterm", version, about = "MyTerm on the Linux command line: your hosts, history and SSH certificates from the MyTerm vault")]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Join your vault through the sync server (once per machine)
    Join {
        /// Sync server address, e.g. https://myterm.example.com (asked if left out;
        /// the one used last is offered)
        url: Option<String>,
        /// Vault name (asked if left out)
        #[arg(long)]
        name: Option<String>,
        /// What this machine takes: full, certs (hosts and certificates, no stored passwords) or hosts
        #[arg(long)]
        scope: Option<String>,
        /// Start a new vault on the server instead (when you have no MyTerm vault yet)
        #[arg(long)]
        create: bool,
    },
    /// Change a host's options
    Set {
        host: String,
        /// Sign in with this device's MyTerm certificate (on/off)
        #[arg(long)]
        certificate: Option<OnOff>,
        /// Keep the session running in tmux on the server (on/off)
        #[arg(long)]
        keep_session: Option<OnOff>,
        /// Jump host (a host label), or "none"
        #[arg(long)]
        via: Option<String>,
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        /// Comma-separated tags (replaces the existing ones)
        #[arg(long)]
        tags: Option<String>,
    },
    /// Unlock and keep the vault unlocked for a while (default 15 minutes idle)
    Unlock {
        #[arg(long, default_value_t = 15)]
        minutes: u64,
    },
    /// Lock now
    Lock,
    /// This machine's state: vault, sync, scope, certificate
    Status,
    /// Sync with the sync server now
    Sync,
    /// List hosts (optionally filtered by words)
    Hosts {
        filter: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Connect to a host, or run a command on it
    Ssh {
        host: String,
        /// Run in tmux on the server and reattach (overrides the host setting); NAME defaults to myterm-1
        #[arg(long, value_name = "NAME", num_args = 0..=1, default_missing_value = "myterm-1")]
        tmux: Option<String>,
        /// Don't use tmux even if the host has "Keep session running"
        #[arg(long)]
        no_tmux: bool,
        /// Command to run instead of a shell
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Run a command on many hosts in parallel, output grouped per host
    Run {
        command: String,
        /// Hosts (labels); or use --tag
        hosts: Vec<String>,
        #[arg(short, long)]
        tag: Vec<String>,
        #[arg(long, default_value_t = 8)]
        parallel: usize,
        /// Prefix every line with the host instead of grouping
        #[arg(long)]
        prefix: bool,
        #[arg(long, default_value_t = 120)]
        timeout: u64,
    },
    /// Open hosts in tmux panes with typing sent to all of them
    Multi {
        hosts: Vec<String>,
        #[arg(short, long)]
        tag: Vec<String>,
    },
    /// Import hosts from an OpenSSH config file
    Import {
        #[arg(default_value = "~/.ssh/config")]
        path: String,
    },
    /// Show, renew or install SSH certificate trust
    Cert {
        #[arg(long)]
        renew: bool,
        /// Make this machine's sshd trust MyTerm certificates (uses sudo)
        #[arg(long)]
        trust: bool,
    },
    /// Devices syncing with this vault
    Devices,
    /// Rename this device (as shown in the Devices list)
    Rename { name: String },
    /// Print this device's audit log (JSON lines)
    Audit,
    /// Scheduled jobs: run a command on hosts at a time or on a repeat, on a runner
    Jobs {
        #[command(subcommand)]
        cmd: JobsCmd,
    },
    /// This machine as a runner: the always-on device that runs scheduled jobs
    Runner {
        #[command(subcommand)]
        cmd: RunnerCmd,
    },
    /// Shell completions: myterm completions bash > ~/.local/share/bash-completion/completions/myterm
    Completions { shell: clap_complete::Shell },
    /// e2e: what a phone would sign to approve a job (JSON: payload, message hex)
    #[command(name = "__approval-request", hide = true)]
    ApprovalRequest { job: String, from: i64, until: i64 },
    /// e2e: store a signed approval (payload file, DER signature file)
    #[command(name = "__approval-record", hide = true)]
    ApprovalRecord { payload: String, signature: String },
    /// e2e: publish an approval key (SEC1 public key, hex)
    #[command(name = "__approval-key", hide = true)]
    ApprovalKey { public_hex: String },
    #[command(name = "__keyholder", hide = true)]
    KeyHolder { device: String, idle: u64 },
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once
enum JobsCmd {
    /// Schedule a command (or a snippet) on hosts or tags
    Add {
        name: String,
        /// The command to run (or use --snippet)
        #[arg(long, short)]
        command: Option<String>,
        /// Run this snippet's command (by name)
        #[arg(long)]
        snippet: Option<String>,
        /// Hosts (labels); repeat for more
        #[arg(long = "host")]
        hosts: Vec<String>,
        #[arg(long = "tag", short)]
        tags: Vec<String>,
        /// Once, at this time: "2026-12-25 03:00" (in --tz) or an RFC 3339 time
        #[arg(long)]
        at: Option<String>,
        /// Repeating, on this cron pattern: minute hour day-of-month month day-of-week, e.g. "15 3 * * 0"
        #[arg(long)]
        cron: Option<String>,
        /// Time zone for --at and --cron (default: this machine's)
        #[arg(long)]
        tz: Option<String>,
        /// The runner device that runs it (see `myterm devices`)
        #[arg(long)]
        runner: String,
        #[arg(long, default_value_t = 4)]
        parallel: u32,
        /// Seconds each host may take
        #[arg(long, default_value_t = 120)]
        timeout: u32,
        #[arg(long, default_value_t = 20)]
        max_hosts: u32,
        /// Alerts through the runner's webhook: never, failures or always
        #[arg(long, default_value = "failures")]
        notify: String,
    },
    /// Every job, with its next and last run
    List,
    /// A job's details and its recent runs (with each host's output)
    Show { job: String },
    /// A job's recent runs
    Runs {
        job: String,
        /// Include each host's output
        #[arg(long, short)]
        verbose: bool,
    },
    Enable { job: String },
    Disable { job: String },
    /// Ask the runner to run it once now (it must be approved there)
    RunNow { job: String },
    /// Withdraw its approval: the runner stops running it until it's approved again
    Withdraw { job: String },
    Remove { job: String },
}

#[derive(Subcommand)]
enum RunnerCmd {
    /// Make this machine a runner: joins the vault as a device of its own (hosts and certificates only)
    Join {
        url: Option<String>,
        #[arg(long)]
        name: Option<String>,
    },
    /// Run scheduled jobs (stays running; asks for the master password once)
    Start {
        /// Read the master password from this file instead (e.g. a systemd credential)
        #[arg(long)]
        password_file: Option<String>,
    },
    /// Approve a job to run here: shows exactly what runs, where and until when
    Approve {
        job: String,
        /// How long: e.g. 24h, 30d (most: 96h for one-off jobs, 365d for repeating)
        #[arg(long = "for")]
        for_: Option<String>,
        #[arg(long, short)]
        yes: bool,
    },
    /// Withdraw a job's approval (here or from a phone) until it's approved again
    Revoke { job: String },
    /// Trust a phone's approval key, after comparing its fingerprint with the phone
    Trust {
        /// Only this device (id or name)
        device: Option<String>,
    },
    /// Stop trusting a device's approval key
    Untrust { device: String },
    /// This runner's jobs: approval, next run and last result
    Status,
    /// Where alerts go: an ntfy topic URL or a Home Assistant webhook URL
    Webhook {
        url: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// A systemd service for the runner (prints it; see the user guide)
    Unit,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum OnOff {
    On,
    Off,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match real_main(cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("myterm: {e:#}");
            ExitCode::from(1)
        }
    }
}

/// Runs async work, then drops the runtime without waiting for the
/// keyboard reader (a blocking read that only ends at the next key press).
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    let out = rt.block_on(f);
    rt.shutdown_background();
    out
}

/// Unlocks, keeping the key in the key holder for the next commands.
fn unlock(store: &Store) -> Result<()> {
    if store.engine.is_unlocked() {
        return Ok(());
    }
    if !store.has_vault() {
        bail!("this machine hasn't joined a vault yet: run `myterm join`");
    }
    if let Some(mk) = keyholder::fetch(&store.device_id()) {
        return store.engine.unlock_with_master_key(mk);
    }
    let password = prompt::secret("MyTerm master password: ")?;
    let mk = store.unwrap(&password)?;
    store.engine.unlock_with_master_key(mk.clone())?;
    let minutes: u64 = std::env::var("MYTERM_UNLOCK_MINUTES").ok().and_then(|v| v.parse().ok()).unwrap_or(15);
    if minutes > 0 {
        if let Err(e) = keyholder::start(&store.device_id(), &mk, minutes * 60) {
            eprintln!("(couldn't keep the vault unlocked: {e})");
        }
    }
    Ok(())
}

/// Syncs if the last sync was more than a minute ago; problems are warnings.
fn sync_quietly(store: &mut Store) {
    if store.str("syncUrl").is_none() {
        return;
    }
    let last = store.meta.get("syncLastAt").and_then(Value::as_u64).unwrap_or(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    if now.saturating_sub(last) < 60_000 {
        return;
    }
    if let Err(e) = sync::sync_now(store) {
        eprintln!("(sync: {e})");
    }
}

/// Syncs now, whenever the last sync was (jobs and runner commands).
fn sync_fresh(store: &mut Store) {
    if store.str("syncUrl").is_some() {
        if let Err(e) = sync::sync_now(store) {
            eprintln!("(sync: {e})");
        }
    }
}

fn find_host(hosts: &[HostDto], name: &str) -> Result<HostDto> {
    let n = name.to_lowercase();
    if let Some(h) = hosts.iter().find(|h| h.label.to_lowercase() == n || h.address.to_lowercase() == n || h.id == name) {
        return Ok(h.clone_dto());
    }
    let partial: Vec<&HostDto> = hosts.iter().filter(|h| h.label.to_lowercase().contains(&n)).collect();
    match partial.len() {
        1 => Ok(partial[0].clone_dto()),
        0 => bail!("no host called {name} (see `myterm hosts`)"),
        _ => bail!("{name} matches {}", partial.iter().map(|h| h.label.as_str()).collect::<Vec<_>>().join(", ")),
    }
}

fn select_hosts(hosts: &[HostDto], names: &[String], tags: &[String]) -> Result<Vec<HostDto>> {
    let mut out: Vec<HostDto> = Vec::new();
    for n in names {
        let h = find_host(hosts, n)?;
        if !out.iter().any(|o| o.id == h.id) {
            out.push(h);
        }
    }
    for t in tags {
        let t = t.to_lowercase();
        for h in hosts.iter().filter(|h| h.tags.iter().any(|x| x.to_lowercase() == t)) {
            if !out.iter().any(|o| o.id == h.id) {
                out.push(h.clone_dto());
            }
        }
    }
    if out.is_empty() {
        bail!("no hosts selected: name some, or use --tag");
    }
    Ok(out)
}

fn expand_home(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", std::env::var("HOME").unwrap_or_default()),
        None => p.to_string(),
    }
}

fn real_main(cli: Cli) -> Result<u8> {
    if let Some(Cmd::KeyHolder { device, idle }) = &cli.command {
        keyholder::serve(device, *idle)?;
        return Ok(0);
    }
    if let Some(Cmd::Completions { shell }) = &cli.command {
        use clap::CommandFactory;
        clap_complete::generate(*shell, &mut Cli::command(), "myterm", &mut std::io::stdout());
        return Ok(0);
    }
    let mut cli = cli;
    if let Some(Cmd::Runner { cmd }) = &cli.command {
        // The runner is a device of its own, with its own folder.
        std::env::set_var("MYTERM_HOME", jobs::runner_home());
        std::env::set_var("MYTERM_RUNNER", "1");
        if let RunnerCmd::Join { url, name } = cmd {
            cli.command = Some(Cmd::Join { url: url.clone(), name: name.clone(), scope: Some("certs".into()), create: false });
        }
    }
    let mut store = Store::open()?;
    match cli.command {
        None => {
            unlock(&store)?;
            sync_quietly(&mut store);
            let mut hosts = store.engine.list_hosts();
            hosts.sort_by_key(|h| h.label.to_lowercase());
            if hosts.is_empty() {
                bail!("no hosts yet: add some in the app, or run `myterm import`");
            }
            let Some(host) = picker::pick(&hosts)? else { return Ok(0) };
            connect(&mut store, &host, None, false)
        }
        Some(Cmd::Join { url, name, scope, create }) => {
            if store.has_vault() && !prompt::yes("This machine has already joined a vault. Join again?", false)? {
                return Ok(0);
            }
            let url = match url {
                Some(u) => u,
                None => {
                    let last = store.str("syncUrl").unwrap_or_default();
                    let q = if last.is_empty() {
                        format!("Sync server address (e.g. {})", sync::EXAMPLE_URL)
                    } else {
                        "Sync server address".to_string()
                    };
                    prompt::ask(&q, &last)?
                }
            };
            let url = sync::normalise_url(&url)?;
            println!("Joining your MyTerm vault through {url}.");
            let token = prompt::secret("Server token (MYTERM_SYNC_TOKEN on the sync server): ")?;
            let name = match name {
                Some(n) => n,
                None => prompt::ask("Vault name (as shown in the app's Sync settings)", "")?,
            };
            let scope = match scope {
                Some(s) => Scope::parse(&s).ok_or_else(|| anyhow!("--scope is full, certs or hosts"))?,
                None => {
                    println!("What should this machine take from the vault?");
                    for (i, s) in [Scope::Full, Scope::Certs, Scope::Hosts].iter().enumerate() {
                        println!("  {}. {:<5}  {}", i + 1, s.as_str(), s.describe());
                    }
                    match prompt::ask("Choose", "2")?.as_str() {
                        "1" | "full" => Scope::Full,
                        "3" | "hosts" => Scope::Hosts,
                        _ => Scope::Certs,
                    }
                }
            };
            let password = prompt::secret("Master password: ")?;
            store.meta.insert("scope".into(), json!(scope.as_str()));
            if std::env::var("MYTERM_RUNNER").is_ok() && !store.meta.contains_key("deviceName") {
                store.meta.insert("deviceName".into(), json!(format!("MyTerm runner on {}", store::hostname())));
            }
            let mk = if create {
                if password.chars().count() < 12 {
                    bail!("use a master password of at least 12 characters");
                }
                if prompt::secret("Master password again: ")? != password {
                    bail!("the passwords don't match");
                }
                sync::create(&mut store, &url, &token, &name, &password)?
            } else {
                sync::join(&mut store, &url, &token, &name, &password)?
            };
            let summary = sync::sync_now(&mut store)?;
            let _ = keyholder::start(&store.device_id(), &mk, 15 * 60);
            println!("Joined vault {name} as {} ({}). Sync: {summary}.", store.device_name(), scope.as_str());
            println!("{} hosts. Try `myterm` to pick one.", store.engine.list_hosts().len());
            if scope != Scope::Hosts {
                match sync::renew_certificate(&store, false, 2 * 3600) {
                    Ok(_) => println!("SSH certificate issued."),
                    Err(e) => println!("No SSH certificate: {e}"),
                }
            }
            Ok(0)
        }
        Some(Cmd::Set { host, certificate, keep_session, via, user, port, tags }) => {
            unlock(&store)?;
            let hosts = store.engine.list_hosts();
            let mut h = find_host(&hosts, &host)?;
            let on = |v: OnOff| matches!(v, OnOff::On);
            if let Some(v) = certificate {
                h.use_certificate = Some(on(v));
            }
            if let Some(v) = keep_session {
                h.persistent = Some(on(v));
            }
            if let Some(v) = via {
                h.jump_chain = if v == "none" { vec![] } else { vec![find_host(&hosts, &v)?.id] };
            }
            if let Some(u) = user {
                h.username = u;
            }
            if let Some(p) = port {
                h.port = Some(p);
            }
            if let Some(t) = tags {
                h.tags = t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            }
            let label = h.label.clone();
            store.engine.upsert_host(h)?;
            store.save()?;
            sync_quietly(&mut store);
            println!("Updated {label}.");
            Ok(0)
        }
        Some(Cmd::Unlock { minutes }) => {
            keyholder::lock(&store.device_id());
            let password = prompt::secret("MyTerm master password: ")?;
            let mk = store.unwrap(&password)?;
            keyholder::start(&store.device_id(), &mk, minutes * 60)?;
            println!("Unlocked for {minutes} minutes of inactivity. `myterm lock` locks now.");
            Ok(0)
        }
        Some(Cmd::Lock) => {
            println!("{}", if keyholder::lock(&store.device_id()) { "Locked." } else { "Already locked." });
            Ok(0)
        }
        Some(Cmd::Status) => {
            println!("Device:      {} ({})", store.device_name(), &store.device_id()[..8]);
            println!("Vault:       {}", if store.has_vault() { store.str("syncVaultName").unwrap_or_else(|| "joined".into()) } else { "not joined: run `myterm join`".into() });
            println!("Sync server: {}", store.str("syncUrl").unwrap_or_else(|| "-".into()));
            println!("Scope:       {} ({})", store.scope().as_str(), store.scope().describe());
            match keyholder::status(&store.device_id()) {
                Some(s) => println!("Unlocked:    yes, locks after {} min idle", s / 60 + 1),
                None => println!("Unlocked:    no"),
            }
            if store.engine.is_unlocked() || keyholder::status(&store.device_id()).is_some() {
                unlock(&store)?;
                match store.engine.ssh_certificate() {
                    Some(c) => println!("Certificate: {} for {}, until {}", c.key_id, c.principals.join(","), fmt_time(c.valid_before)),
                    None => println!("Certificate: none"),
                }
                println!("Hosts:       {}", store.engine.list_hosts().len());
            }
            Ok(0)
        }
        Some(Cmd::Sync) => {
            unlock(&store)?;
            println!("Synced: {}", sync::sync_now(&mut store)?);
            Ok(0)
        }
        Some(Cmd::Hosts { filter, json }) => {
            unlock(&store)?;
            sync_quietly(&mut store);
            let all = store.engine.list_hosts();
            let words = filter.join(" ").to_lowercase();
            let mut hosts: Vec<&HostDto> = all
                .iter()
                .filter(|h| {
                    words.split_whitespace().all(|w| {
                        h.label.to_lowercase().contains(w) || h.address.to_lowercase().contains(w) || h.tags.iter().any(|t| t.to_lowercase().contains(w))
                    })
                })
                .collect();
            hosts.sort_by_key(|h| h.label.to_lowercase());
            let label_of = |id: &str| all.iter().find(|h| h.id == id).map(|h| h.label.clone()).unwrap_or_else(|| id.to_string());
            if json {
                let v: Vec<Value> = hosts
                    .iter()
                    .map(|h| {
                        json!({"id": h.id, "label": h.label, "address": h.address, "port": h.port.unwrap_or(22),
                               "user": h.username, "tags": h.tags, "via": h.jump_chain.iter().map(|j| label_of(j)).collect::<Vec<_>>(),
                               "certificate": h.use_certificate == Some(true), "keep_session": h.persistent == Some(true)})
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                for h in hosts {
                    let via = if h.jump_chain.is_empty() { String::new() } else { format!(" via {}", h.jump_chain.iter().map(|j| label_of(j)).collect::<Vec<_>>().join(",")) };
                    let auth = if h.use_certificate == Some(true) {
                        "certificate"
                    } else if store.engine.host_has_credential(h.id.clone()) {
                        "saved"
                    } else {
                        "ask"
                    };
                    let tags = if h.tags.is_empty() { String::new() } else { format!(" [{}]", h.tags.join(", ")) };
                    println!("{:<20} {:<32} {:<11}{via}{tags}", h.label, picker::describe(h), auth);
                }
            }
            Ok(0)
        }
        Some(Cmd::Ssh { host, tmux, no_tmux, command }) => {
            unlock(&store)?;
            sync_quietly(&mut store);
            let h = find_host(&store.engine.list_hosts(), &host)?;
            if !command.is_empty() {
                let store = Arc::new(store);
                let outcomes = block_on(run::run(store.clone(), vec![h], command.join(" "), 1, 3600, true));
                let o = &outcomes[0];
                print!("{}", o.output);
                if let Some(e) = &o.error {
                    eprintln!("myterm: {e}");
                    return Ok(255);
                }
                let _ = store.save();
                return Ok(o.code.unwrap_or(0).min(255) as u8);
            }
            let tmux = if no_tmux { None } else { tmux.or_else(|| (h.persistent == Some(true)).then(|| "myterm-1".to_string())) };
            connect(&mut store, &h, tmux, true)
        }
        Some(Cmd::Run { command, hosts, tag, parallel, prefix, timeout }) => {
            unlock(&store)?;
            sync_quietly(&mut store);
            let selected = select_hosts(&store.engine.list_hosts(), &hosts, &tag)?;
            let store = Arc::new(store);
            let outcomes = block_on(run::run(store.clone(), selected, command, parallel, timeout, true));
            let failed = run::print(&outcomes, prefix);
            let _ = store.save();
            Ok(if failed == 0 { 0 } else { 1 })
        }
        Some(Cmd::Multi { hosts, tag }) => {
            unlock(&store)?; // starts the key holder, so the panes don't each ask
            let selected = select_hosts(&store.engine.list_hosts(), &hosts, &tag)?;
            multi(&selected)
        }
        Some(Cmd::Import { path }) => {
            unlock(&store)?;
            let path = expand_home(&path);
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
            let entries = import::parse(&text);
            let (added, updated) = import::apply(&store.engine, &entries)?;
            store.save()?;
            println!("Imported from {path}: {added} added, {updated} updated (tag \"imported\").");
            println!("Keys stay in ~/.ssh; set a password, key or certificate for each host in the app.");
            sync_quietly(&mut store);
            Ok(0)
        }
        Some(Cmd::Cert { renew, trust }) => {
            unlock(&store)?;
            if trust {
                return trust_ca(&store);
            }
            if renew {
                sync::renew_certificate(&store, true, 0)?;
            }
            match store.engine.ssh_certificate() {
                Some(c) => {
                    println!("Certificate {} for {}", c.key_id, c.principals.join(", "));
                    println!("Valid until {}", fmt_time(c.valid_before));
                }
                None => println!("No certificate yet: `myterm cert --renew` gets one."),
            }
            Ok(0)
        }
        Some(Cmd::Devices) => {
            unlock(&store)?;
            let me = store.device_id();
            for d in sync::devices(&store)? {
                let id = d["device_id"].as_str().unwrap_or("");
                println!(
                    "{:<32} {:<10} last synced {}{}",
                    d["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("(unnamed)"),
                    &id[..8.min(id.len())],
                    fmt_time(d["last_seen"].as_u64().unwrap_or(0)),
                    if id == me { "  (this machine)" } else { "" }
                );
            }
            println!("Forget or revoke devices in the app: Settings > Sync > Devices.");
            Ok(0)
        }
        Some(Cmd::Rename { name }) => {
            store.meta.insert("deviceName".into(), json!(name.trim()));
            store.write_meta()?;
            println!("This device is now \"{}\" (the Devices list updates at the next sync).", name.trim());
            Ok(0)
        }
        Some(Cmd::Audit) => {
            unlock(&store)?;
            print!("{}", store.engine.export_audit_jsonl());
            Ok(0)
        }
        Some(Cmd::Jobs { cmd }) => jobs_cmd(&mut store, cmd),
        Some(Cmd::ApprovalRequest { job, from, until }) => {
            unlock(&store)?;
            sync_fresh(&mut store);
            let j = find_job(&store.engine.list_jobs(), &job)?;
            let req = store.engine.prepare_job_approval(j.id, from, until)?;
            println!("{}", json!({"payload": req.payload, "message": myterm_core::sha256::hex(&req.message)}));
            Ok(0)
        }
        Some(Cmd::ApprovalRecord { payload, signature }) => {
            unlock(&store)?;
            store.engine.record_job_approval(std::fs::read_to_string(payload)?, std::fs::read(signature)?)?;
            store.save()?;
            sync::sync_now(&mut store)?;
            Ok(0)
        }
        Some(Cmd::ApprovalKey { public_hex }) => {
            unlock(&store)?;
            let bytes: Vec<u8> = (0..public_hex.len()).step_by(2).map(|i| u8::from_str_radix(&public_hex[i..i + 2], 16)).collect::<std::result::Result<_, _>>()?;
            let name = store.device_name();
            store.engine.publish_approval_key(bytes, "Software".into(), name)?;
            store.save()?;
            sync::sync_now(&mut store)?;
            Ok(0)
        }
        Some(Cmd::Runner { cmd }) => runner_cmd(store, cmd),
        Some(Cmd::KeyHolder { .. }) | Some(Cmd::Completions { .. }) => unreachable!(),
    }
}

fn connect(store: &mut Store, host: &HostDto, tmux: Option<String>, _named: bool) -> Result<u8> {
    let tmux = tmux.or_else(|| (host.persistent == Some(true)).then(|| "myterm-1".to_string()));
    let code = block_on(term::interactive(store, host, tmux))?;
    let _ = store.save();
    sync_quietly(store);
    Ok(code.clamp(0, 255) as u8)
}

fn multi(hosts: &[HostDto]) -> Result<u8> {
    use std::process::Command;
    if Command::new("tmux").arg("-V").output().is_err() {
        bail!("`myterm multi` uses tmux on this machine: install it (sudo apt install tmux)");
    }
    let exe = std::env::current_exe()?.to_string_lossy().to_string();
    let cmd = |h: &HostDto| format!("'{exe}' ssh '{}'", h.label.replace('\'', ""));
    let inside = std::env::var("TMUX").is_ok();
    let session = format!("myterm-{}", std::process::id());
    let first = &hosts[0];
    let status = if inside {
        Command::new("tmux").args(["new-window", "-n", "myterm", &cmd(first)]).status()?
    } else {
        Command::new("tmux").args(["new-session", "-d", "-s", &session, "-n", "myterm", &cmd(first)]).status()?
    };
    if !status.success() {
        bail!("tmux couldn't open a window");
    }
    let target = if inside { "myterm".to_string() } else { format!("{session}:myterm") };
    for h in &hosts[1..] {
        Command::new("tmux").args(["split-window", "-t", &target, &cmd(h)]).status()?;
        Command::new("tmux").args(["select-layout", "-t", &target, "tiled"]).status()?;
    }
    Command::new("tmux").args(["set-window-option", "-t", &target, "synchronize-panes", "on"]).status()?;
    println!("Typing goes to all {} panes. Turn it off: Ctrl+b then :setw synchronize-panes off", hosts.len());
    if !inside {
        Command::new("tmux").args(["attach", "-t", &session]).status()?;
    }
    Ok(0)
}

fn trust_ca(store: &Store) -> Result<u8> {
    let ca = sync::ca_public_key(store)?;
    if !ca.starts_with("ssh-") || ca.contains('\'') || ca.contains('\n') {
        bail!("unexpected CA key from the server");
    }
    println!("Making this machine's sshd trust MyTerm certificates (CA: {}…).", &ca[..40.min(ca.len())]);
    let script = format!(
        "set -e\n\
         printf '%s\\n' '{ca}' > /etc/ssh/myterm_user_ca.pub\n\
         chmod 644 /etc/ssh/myterm_user_ca.pub\n\
         if [ -d /etc/ssh/sshd_config.d ] && grep -qiE '^Include /etc/ssh/sshd_config.d' /etc/ssh/sshd_config; then\n\
           echo 'TrustedUserCAKeys /etc/ssh/myterm_user_ca.pub' > /etc/ssh/sshd_config.d/myterm-ca.conf\n\
         elif ! grep -q '^TrustedUserCAKeys /etc/ssh/myterm_user_ca.pub' /etc/ssh/sshd_config; then\n\
           echo 'TrustedUserCAKeys /etc/ssh/myterm_user_ca.pub' >> /etc/ssh/sshd_config\n\
         fi\n\
         sshd -t\n\
         systemctl reload ssh 2>/dev/null || systemctl reload sshd\n"
    );
    let status = std::process::Command::new("sudo").args(["sh", "-c", &script]).status()?;
    if !status.success() {
        bail!("that didn't finish; nothing was reloaded if sshd -t failed");
    }
    println!("Done: sshd accepts MyTerm certificates for the login names the sync server signs for.");
    Ok(0)
}

fn fmt_time(unix: u64) -> String {
    if unix == 0 {
        return "never".into();
    }
    // Local time via libc, to avoid a date dependency.
    let t = unix as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

// ------------------------------------------------------------ jobs

fn find_job(jobs: &[JobDto], name: &str) -> Result<JobDto> {
    let n = name.to_lowercase();
    if let Some(j) = jobs.iter().find(|j| j.name.to_lowercase() == n || j.id == name) {
        return Ok(j.clone());
    }
    let partial: Vec<&JobDto> = jobs.iter().filter(|j| j.name.to_lowercase().contains(&n)).collect();
    match partial.len() {
        1 => Ok(partial[0].clone()),
        0 => bail!("no job called {name} (see `myterm jobs list`)"),
        _ => bail!("{name} matches {}", partial.iter().map(|j| j.name.as_str()).collect::<Vec<_>>().join(", ")),
    }
}

/// (device id, name) of each device, for runner names.
fn device_names(store: &Store) -> Vec<(String, String)> {
    sync::devices(store)
        .unwrap_or_default()
        .iter()
        .map(|d| (d["device_id"].as_str().unwrap_or("").to_string(), d["name"].as_str().unwrap_or("").to_string()))
        .collect()
}

fn runner_name(devices: &[(String, String)], id: &str) -> String {
    devices.iter().find(|(d, _)| d == id).map(|(_, n)| n.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| id[..8.min(id.len())].to_string())
}

fn jobs_cmd(store: &mut Store, cmd: JobsCmd) -> Result<u8> {
    unlock(store)?;
    sync_fresh(store); // job state comes from the runner: always up to date
    let jobs = store.engine.list_jobs();
    match cmd {
        JobsCmd::Add { name, command, snippet, hosts, tags, at, cron, tz, runner, parallel, timeout, max_hosts, notify } => {
            if jobs.iter().any(|j| j.name.eq_ignore_ascii_case(&name)) {
                bail!("there's already a job called {name}");
            }
            if !["never", "failures", "always"].contains(&notify.as_str()) {
                bail!("--notify is never, failures or always");
            }
            let tz = tz.unwrap_or_else(jobs::local_tz);
            let schedule = match (at, cron) {
                (Some(a), None) => jobs::once_schedule(&a, &tz)?,
                (None, Some(c)) => format!("cron:CRON_TZ={tz} {}", c.trim()),
                _ => bail!("give either --at (once) or --cron (repeating)"),
            };
            jobs::Schedule::parse(&schedule)?;
            let snippet_id = match &snippet {
                Some(sn) => {
                    let n = sn.to_lowercase();
                    store.engine.list_snippets().into_iter().find(|s| s.name.to_lowercase() == n).map(|s| s.id).ok_or_else(|| anyhow!("no snippet called {sn}"))?
                }
                None => String::new(),
            };
            let command = match (command, &snippet) {
                (Some(c), None) => c,
                (None, Some(_)) => String::new(),
                _ => bail!("give either --command or --snippet"),
            };
            let all = store.engine.list_hosts();
            let mut host_ids = Vec::new();
            for h in &hosts {
                host_ids.push(find_host(&all, h)?.id);
            }
            let devices = device_names(store);
            let rl = runner.to_lowercase();
            let exact: Vec<&(String, String)> = devices.iter().filter(|(id, n)| id.starts_with(&runner) || n.to_lowercase() == rl).collect();
            let matches = if exact.is_empty() { devices.iter().filter(|(_, n)| n.to_lowercase().contains(&rl)).collect() } else { exact };
            let runner_id = match matches.len() {
                1 => matches[0].0.clone(),
                0 => bail!("no device matches --runner {runner} (see `myterm devices`; set one up with `myterm runner join`)"),
                _ => bail!("--runner {runner} matches {}", matches.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ")),
            };
            let job = JobDto {
                id: store::new_device_id(),
                name: name.clone(),
                command,
                snippet_id,
                host_ids,
                tags,
                schedule,
                runner: runner_id.clone(),
                parallel,
                timeout_s: timeout,
                max_hosts,
                enabled: true,
                notify,
                next_run: 0,
                run_now: 0,
            };
            let r = jobs::resolve(store, &job)?;
            store.engine.upsert_job(job)?;
            store.save()?;
            sync::sync_now(store)?;
            println!("Added {name}: {} on {} hosts, on {}.", r.schedule.describe(), r.hosts.len(), runner_name(&devices, &runner_id));
            for h in &r.hosts {
                if h.use_certificate != Some(true) {
                    println!("  ⚠ {} has no certificate sign-in: a runner holds no stored passwords, so it will fail there.", h.label);
                }
            }
            println!("It runs once approved on the runner: `myterm runner approve \"{name}\"` there.");
            Ok(0)
        }
        JobsCmd::List => {
            if jobs.is_empty() {
                println!("No jobs yet: `myterm jobs add` schedules one.");
                return Ok(0);
            }
            let devices = device_names(store);
            for j in &jobs {
                let sched = jobs::Schedule::parse(&j.schedule).map(|s| s.describe()).unwrap_or_else(|e| e.to_string());
                let last = jobs::last_run(store, &j.id)
                    .map(|v| format!("{} {}", v["status"].as_str().unwrap_or("?"), jobs::fmt(v["started"].as_i64().unwrap_or(0))))
                    .unwrap_or_else(|| "no runs yet".into());
                println!("{}{}", j.name, if j.enabled { "" } else { "  (disabled)" });
                println!("  {sched}, on {}", runner_name(&devices, &j.runner));
                println!("  {}", job_state_line(&store.engine.job_status(j.id.clone())));
                println!("  next {}, last {last}", jobs::fmt(j.next_run as i64));
            }
            Ok(0)
        }
        JobsCmd::Show { job } => {
            let j = find_job(&jobs, &job)?;
            let devices = device_names(store);
            println!("{}{}", j.name, if j.enabled { "" } else { "  (disabled)" });
            match jobs::resolve(store, &j) {
                Ok(r) => {
                    println!("Schedule: {}", r.schedule.describe());
                    println!("Command:  {}", r.command);
                    println!("Hosts:    {}", r.hosts.iter().map(|h| h.label.as_str()).collect::<Vec<_>>().join(", "));
                }
                Err(e) => println!("Can't run: {e}"),
            }
            println!("Runner:   {}; alerts: {}", runner_name(&devices, &j.runner), j.notify);
            println!("State:    {}", job_state_line(&store.engine.job_status(j.id.clone())));
            println!("Next run: {}", jobs::fmt(j.next_run as i64));
            println!();
            jobs::print_runs(store, &j, false);
            Ok(0)
        }
        JobsCmd::Runs { job, verbose } => {
            let j = find_job(&jobs, &job)?;
            jobs::print_runs(store, &j, verbose);
            Ok(0)
        }
        JobsCmd::Enable { job } => set_enabled(store, &jobs, &job, true),
        JobsCmd::Disable { job } => set_enabled(store, &jobs, &job, false),
        JobsCmd::RunNow { job } => {
            let j = find_job(&jobs, &job)?;
            store.engine.request_job_run(j.id.clone())?;
            store.save()?;
            sync::sync_now(store)?;
            println!("Asked the runner to run {} now: it does so at its next sync (within a minute), if it's approved there.", j.name);
            Ok(0)
        }
        JobsCmd::Withdraw { job } => {
            let j = find_job(&jobs, &job)?;
            store.engine.withdraw_job_approval(j.id.clone())?;
            store.save()?;
            sync::sync_now(store)?;
            println!("{}: approval withdrawn. The runner stops running it at its next sync.", j.name);
            Ok(0)
        }
        JobsCmd::Remove { job } => {
            let j = find_job(&jobs, &job)?;
            if !prompt::yes(&format!("Remove {} and its run history?", j.name), false)? {
                return Ok(0);
            }
            store.engine.delete_job(j.id.clone())?;
            store.save()?;
            sync::sync_now(store)?;
            println!("Removed {}.", j.name);
            Ok(0)
        }
    }
}

/// The runner's word on a job, for people.
fn job_state_line(status: &str) -> String {
    let v: Value = serde_json::from_str(status).unwrap_or_default();
    match v["state"].as_str() {
        None => "not seen by its runner yet".into(),
        Some("approved") => format!("approved until {} by {}", jobs::fmt(v["until"].as_i64().unwrap_or(0)), v["by"].as_str().unwrap_or("runner")),
        Some(_) => v["detail"].as_str().unwrap_or("").to_string(),
    }
}

fn set_enabled(store: &mut Store, jobs: &[JobDto], name: &str, on: bool) -> Result<u8> {
    let mut j = find_job(jobs, name)?;
    j.enabled = on;
    let n = j.name.clone();
    store.engine.upsert_job(j)?;
    store.save()?;
    sync::sync_now(store)?;
    println!("{n} {}.", if on { "enabled" } else { "disabled (it won't run until enabled again)" });
    Ok(0)
}

fn runner_cmd(mut store: Store, cmd: RunnerCmd) -> Result<u8> {
    if !store.has_vault() {
        bail!("this machine isn't a runner yet: run `myterm runner join` first");
    }
    let me = store.device_id();
    match cmd {
        RunnerCmd::Join { .. } => unreachable!(),
        RunnerCmd::Start { password_file } => {
            let _lock = jobs::lock_runner()?;
            let password = match password_file {
                Some(f) => std::fs::read_to_string(&f).with_context(|| format!("reading {f}"))?.trim_end_matches(['\n', '\r']).to_string(),
                None => prompt::secret("MyTerm master password (the runner holds it in memory while it runs): ")?,
            };
            let mk = store.unwrap(&password)?;
            drop(password);
            store.engine.unlock_with_master_key(mk)?;
            if store.scope() == Scope::Full {
                eprintln!("Note: this runner has stored passwords and keys (scope full). A runner only needs certificates: `myterm runner join` again with scope certs.");
            }
            println!("Runner {} ({}) started. Ctrl+C stops it.", store.device_name(), &me[..8]);
            let mut runner = jobs::Runner { store: Arc::new(store), state: jobs::read_state(), me, devices: None };
            block_on(async move {
                let mut last_sync = 0i64;
                let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
                loop {
                    if jobs::now() - last_sync >= 60 {
                        if let Some(s) = Arc::get_mut(&mut runner.store) {
                            if let Err(e) = sync::sync_now(s) {
                                eprintln!("(sync: {e})");
                            }
                            let _ = sync::renew_certificate(s, false, 2 * 3600);
                            if let Ok(d) = sync::devices(s) {
                                runner.devices = Some(d.iter().filter_map(|x| x["device_id"].as_str().map(str::to_string)).collect());
                            }
                        } else {
                            eprintln!("(sync skipped: a run still holds the vault)");
                        }
                        last_sync = jobs::now();
                    }
                    match runner.tick().await {
                        Ok(true) => {
                            jobs::write_state(&runner.state)?;
                            if let Some(s) = Arc::get_mut(&mut runner.store) {
                                s.save()?;
                                if let Err(e) = sync::sync_now(s) {
                                    eprintln!("(sync: {e})");
                                }
                                last_sync = jobs::now();
                            } else {
                                eprintln!("(save skipped: a run still holds the vault)");
                            }
                        }
                        Ok(false) => {}
                        Err(e) => eprintln!("(runner: {e:#})"),
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_secs(20)) => {}
                        _ = tokio::signal::ctrl_c() => break,
                        _ = stop.recv() => break,
                    }
                }
                jobs::write_state(&runner.state)?;
                if let Some(s) = Arc::get_mut(&mut runner.store) {
                    s.save()?;
                }
                println!("Runner stopped.");
                Ok::<u8, anyhow::Error>(0)
            })
        }
        RunnerCmd::Approve { job, for_, yes } => {
            unlock(&store)?;
            if !jobs::runner_running() {
                // (A running runner owns the store and syncs it itself.)
                sync_fresh(&mut store);
            }
            let mine: Vec<JobDto> = store.engine.list_jobs().into_iter().filter(|j| j.runner == me).collect();
            let j = find_job(&mine, &job).map_err(|e| anyhow!("{e} on this runner (a new job arrives at the runner's next sync, within a minute)"))?;
            let secs = for_.as_deref().map(jobs::parse_duration).transpose()?;
            jobs::approve(&store, &j, secs, yes)?;
            Ok(0)
        }
        RunnerCmd::Revoke { job } => {
            unlock(&store)?;
            if !jobs::runner_running() {
                // (A running runner owns the store and syncs it itself.)
                sync_fresh(&mut store);
            }
            let mine: Vec<JobDto> = store.engine.list_jobs().into_iter().filter(|j| j.runner == me).collect();
            let j = find_job(&mine, &job)?;
            println!("{}", if jobs::revoke(&store, &j.id)? { format!("{}: approval withdrawn.", j.name) } else { format!("{} wasn't approved.", j.name) });
            Ok(0)
        }
        RunnerCmd::Trust { device } => {
            unlock(&store)?;
            if !jobs::runner_running() {
                sync_fresh(&mut store);
            }
            jobs::trust(&store, device.as_deref())?;
            Ok(0)
        }
        RunnerCmd::Untrust { device } => {
            println!("{}", if jobs::untrust(&device)? { format!("{device}: no longer trusted; its approvals stop counting here.") } else { format!("{device} wasn't trusted.") });
            Ok(0)
        }
        RunnerCmd::Status => {
            unlock(&store)?;
            if !jobs::runner_running() {
                // (A running runner owns the store and syncs it itself.)
                sync_fresh(&mut store);
            }
            println!("Runner {} ({}){}", store.device_name(), &me[..8], if jobs::runner_running() { ", running" } else { ", not running (myterm runner start)" });
            println!("Alerts: {}", jobs::webhook().unwrap_or_else(|| "none (myterm runner webhook URL)".into()));
            match store.engine.ssh_certificate() {
                Some(c) => println!("Certificate: valid until {}", fmt_time(c.valid_before)),
                None => println!("Certificate: none yet (the runner gets one when it starts, if the sync server signs certificates)"),
            }
            let devices: Option<Vec<String>> = sync::devices(&store).ok().map(|d| d.iter().filter_map(|x| x["device_id"].as_str().map(str::to_string)).collect());
            let approvers = jobs::trusted();
            if approvers.is_empty() {
                println!("Approvers: none (jobs are approved here; `myterm runner trust` trusts a phone)");
            }
            for (id, name, fp) in &approvers {
                println!("Approver: {name} ({}), key {fp}", &id[..8.min(id.len())]);
            }
            let mine: Vec<JobDto> = store.engine.list_jobs().into_iter().filter(|j| j.runner == me).collect();
            if mine.is_empty() {
                println!("No jobs for this runner yet.");
            }
            for j in &mine {
                let last = jobs::last_run(&store, &j.id)
                    .map(|v| format!("{} {}", v["status"].as_str().unwrap_or("?"), jobs::fmt(v["started"].as_i64().unwrap_or(0))))
                    .unwrap_or_else(|| "no runs yet".into());
                println!("{}{}", j.name, if j.enabled { "" } else { "  (disabled)" });
                println!("  {}", jobs::approval_summary(&store, j, &me, devices.as_deref()));
                println!("  next {}, last {last}", jobs::fmt(j.next_run as i64));
            }
            Ok(0)
        }
        RunnerCmd::Webhook { url, clear } => {
            match (url, clear) {
                (Some(u), false) => {
                    if !(u.starts_with("https://") || u.starts_with("http://")) {
                        bail!("give an http(s) URL");
                    }
                    jobs::set_webhook(Some(u))?;
                    println!("Alerts go to the webhook (job name, status and failed hosts; never output).");
                }
                (None, true) => {
                    jobs::set_webhook(None)?;
                    println!("Alerts off.");
                }
                _ => println!("{}", jobs::webhook().unwrap_or_else(|| "No webhook set.".into())),
            }
            Ok(0)
        }
        RunnerCmd::Unit => {
            let exe = std::env::current_exe()?.to_string_lossy().to_string();
            let user = std::env::var("USER").unwrap_or_else(|_| "myterm".into());
            println!(
                "# /etc/systemd/system/myterm-runner.service\n\
                 # The master password comes from an encrypted systemd credential:\n\
                 #   sudo systemd-creds encrypt --name=myterm-runner - /etc/credstore.encrypted/myterm-runner\n\
                 # (type the password, then Ctrl+D). It's bound to this machine and readable only by this service.\n\
                 [Unit]\nDescription=MyTerm runner (scheduled jobs)\nAfter=network-online.target\nWants=network-online.target\n\n\
                 [Service]\nUser={user}\nLoadCredentialEncrypted=myterm-runner:/etc/credstore.encrypted/myterm-runner\n\
                 ExecStart={exe} runner start --password-file %d/myterm-runner\n\
                 Restart=on-failure\nRestartSec=30\nNoNewPrivileges=yes\nPrivateTmp=yes\nProtectSystem=strict\n\
                 ReadWritePaths={home}\n\n[Install]\nWantedBy=multi-user.target",
                home = jobs::runner_home().display()
            );
            Ok(0)
        }
    }
}
