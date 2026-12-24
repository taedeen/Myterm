//! Functions and types exposed to Dart.
//!
//! One [`MyTerm`] object per app. It owns the vault (hosts, credentials,
//! snippets are all vault records, so they are encrypted at rest and in
//! sync), the command history, known hosts, the audit log and live
//! sessions. Persistence is a single opaque blob the app writes to its
//! private storage: [`MyTerm::export_store`] / [`MyTerm::import_store`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use flutter_rust_bridge::frb;
#[cfg(feature = "flutter")]
use flutter_rust_bridge::DartFnFuture;
use myterm_core::audit::{AuditKind, AuditLog};
use myterm_core::codec;
use myterm_core::completion::{self, CompletionInput, Snippet};
use myterm_core::health;
use myterm_core::history::{HistoryStore, RecordContext};
use myterm_core::inject::{ConfirmPolicy, CredentialMeta, InjectDecision, Refusal, SecretBuf};
use myterm_core::keybar::{self, KeyAction};
use myterm_core::knownhosts::KnownHost;
#[cfg(feature = "flutter")]
use myterm_core::knownhosts::Verdict;
use myterm_core::model::{self, Group, Host, Overrides};
use myterm_core::session::Session;
use myterm_core::sha256;
use myterm_core::signer::Protection;
use myterm_core::sshkey;
use myterm_ssh::{self as ssh, AsyncDerSigner, Auth, ConnectOptions, Event, HostKeyPrompt, ShellHandle, Target};
use myterm_vault::{self as vault, KdfParams, MasterKey, Vault};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

#[cfg(feature = "flutter")]
use crate::frb_generated::StreamSink;
use crate::native::{EventFn, SignFn};

fn rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime"))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------- DTOs

pub struct HostDto {
    pub id: String,
    pub label: String,
    pub address: String,
    pub port: Option<u16>,
    pub username: String,
    pub group_id: Option<String>,
    pub credential_id: Option<String>,
    pub hardware_key_id: Option<String>,
    pub tags: Vec<String>,
    pub os: Option<String>,
    pub keybar_profile_id: Option<String>,
    pub hardware_keys_only: Option<bool>,
    pub sync_history: Option<bool>,
    pub jump_chain: Vec<String>,
    /// Sign in with this device's MyTerm SSH certificate.
    pub use_certificate: Option<bool>,
    /// Keep the shell running on the server in tmux and reattach to it
    /// (including after a dropped connection, and from other devices).
    pub persistent: Option<bool>,
    /// Show the health card (uptime, load, disk, updates) on connect.
    pub health_card: Option<bool>,
}

/// A scheduled job (see docs/scheduled-broadcast.md). Each field is its own
/// synced record. Who may run it is decided on its runner, not here.
#[derive(Clone, Debug, Default)]
pub struct JobDto {
    pub id: String,
    pub name: String,
    /// The command; empty when `snippet_id` is set.
    pub command: String,
    pub snippet_id: String,
    pub host_ids: Vec<String>,
    pub tags: Vec<String>,
    /// `once:<RFC 3339 time>` or `cron:[CRON_TZ=<zone> ]<min> <hour> <dom> <mon> <dow>`.
    pub schedule: String,
    /// Device id of the runner that runs it.
    pub runner: String,
    pub parallel: u32,
    pub timeout_s: u32,
    pub max_hosts: u32,
    pub enabled: bool,
    /// `never`, `failures` or `always`.
    pub notify: String,
    /// Written by the runner: next run time (Unix seconds, 0 = none), for the apps.
    pub next_run: u64,
    /// Set by "run now" (Unix seconds); the runner runs once per new value.
    pub run_now: u64,
}

/// One run of a job: `data` is the runner's JSON (status, times, per-host results).
#[derive(Clone, Debug)]
pub struct JobRunDto {
    pub job_id: String,
    pub slot: u32,
    pub data: String,
}

/// What a job would run, worked out from the vault as it is now: the
/// command, each host with its route, and the hash an approval covers.
pub struct JobPlanDto {
    pub command: String,
    pub hosts: Vec<JobPlanHostDto>,
    /// SHA-256 of command, schedule and runner.
    pub core: String,
    pub repeating: bool,
    /// Longest approval allowed: 96 hours one-off, 365 days repeating.
    pub max_approval_s: i64,
}

pub struct JobPlanHostDto {
    pub id: String,
    pub label: String,
    /// "user@address:port", jump hosts first, joined by ">".
    pub route: String,
    pub certificate: bool,
}

/// What a phone signs to approve a job, and the record it becomes.
pub struct JobApprovalRequestDto {
    /// The approval record (JSON) without its signature.
    pub payload: String,
    /// The exact bytes to sign.
    pub message: Vec<u8>,
}

/// A device's approval key (its public half, as synced). Runners trust a
/// key only after `myterm runner trust` pins it locally.
pub struct ApprovalKeyDto {
    pub device_id: String,
    pub name: String,
    pub public_sec1: Vec<u8>,
    pub protection: String,
    /// "1a2b 3c4d …": what `myterm runner trust` shows.
    pub fingerprint: String,
}

pub const JOB_ONEOFF_MAX_S: i64 = 96 * 3600;
pub const JOB_REPEAT_MAX_S: i64 = 365 * 86400;
const K_APPROVAL_KEY: &str = "approval_key";
const K_JOB_APPROVAL: &str = "job_approval";
const K_JOB_STATUS: &str = "job_status";

#[frb(ignore)]
/// The bytes an approval signature covers: a domain tag, then each field
/// length-prefixed (u32 big-endian), hosts sorted by id.
pub fn job_approval_message(job_id: &str, runner: &str, core: &str, hosts: &std::collections::BTreeMap<String, String>, approved_at: i64, expires_at: i64) -> Vec<u8> {
    let mut out = b"myterm-job-approval-v1".to_vec();
    let mut put = |b: &[u8]| {
        out.extend_from_slice(&(b.len() as u32).to_be_bytes());
        out.extend_from_slice(b);
    };
    put(job_id.as_bytes());
    put(runner.as_bytes());
    put(core.as_bytes());
    put(approved_at.to_string().as_bytes());
    put(expires_at.to_string().as_bytes());
    put(hosts.len().to_string().as_bytes());
    for (id, route) in hosts {
        put(id.as_bytes());
        put(route.as_bytes());
    }
    out
}

#[frb(ignore)]
/// The signed message of an approval record (its JSON), or None if malformed.
pub fn job_approval_message_of(v: &serde_json::Value) -> Option<Vec<u8>> {
    let hosts: std::collections::BTreeMap<String, String> =
        v["hosts"].as_object()?.iter().map(|(k, r)| Some((k.clone(), r.as_str()?.to_string()))).collect::<Option<_>>()?;
    Some(job_approval_message(v["job"].as_str()?, v["runner"].as_str()?, v["core"].as_str()?, &hosts, v["approved_at"].as_i64()?, v["expires_at"].as_i64()?))
}

#[frb(ignore)]
/// "1a2b 3c4d 5e6f 7a8b 9c0d 1e2f 3a4b 5c6d": SHA-256 of the SEC1 key, first 16 bytes.
pub fn approval_key_fingerprint_of(public_sec1: &[u8]) -> String {
    let h = myterm_core::sha256::hex(&myterm_core::sha256::digest(public_sec1)[..16]);
    h.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).to_string()).collect::<Vec<_>>().join(" ")
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// The host health card (see `myterm_core::health`).
pub struct HealthDto {
    pub uptime: Option<String>,
    pub load: Option<Vec<f32>>,
    pub disk_used_percent: Option<u8>,
    /// e.g. "18 GB"
    pub disk_free: Option<String>,
    pub updates: Option<u32>,
}

/// This device's SSH certificate (see `ssh_certificate`).
pub struct CertificateDto {
    pub key_id: String,
    pub principals: Vec<String>,
    pub valid_after: u64,
    pub valid_before: u64,
}

pub struct GroupDto {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub credential_id: Option<String>,
    pub hardware_keys_only: Option<bool>,
}

pub enum ConfirmDto {
    Always,
    OncePerSession,
    Never,
}

pub enum CredentialKind {
    Password,
    PrivateKey,
}

pub struct CredentialDto {
    pub id: String,
    pub name: String,
    pub kind: CredentialKind,
    pub confirm: ConfirmDto,
    pub never_auto_type: bool,
    pub append_enter: bool,
    pub device_only: bool,
}

pub struct SnippetDto {
    pub id: String,
    pub name: String,
    pub body: String,
    pub params: Vec<String>,
    /// Folder in the library ("" = top level); `/` nests.
    pub folder: String,
    /// Hosts it belongs to; empty = every host.
    pub host_ids: Vec<String>,
    /// Run when a session to one of its hosts connects.
    pub on_connect: bool,
    /// SHA-256 of the body: a device's approval of a run-on-connect snippet
    /// is for this exact text.
    pub fingerprint: String,
}

pub enum KeyActionDto {
    Bytes(Vec<u8>),
    Snippet(String),
    TypePassword(Option<String>),
}

pub struct KeyDto {
    pub label: String,
    pub action: KeyActionDto,
}

pub struct KeybarDto {
    pub id: String,
    pub name: String,
    pub rows: Vec<Vec<KeyDto>>,
}

pub struct SuggestionDto {
    pub line: String,
    pub source: String,
    pub snippet_id: Option<String>,
}

pub enum InjectDto {
    Proceeded,
    NeedConfirmation,
    AskOverride,
    RefusedNeverAutoType,
    RefusedOneTimeCode,
}

#[derive(Clone, Debug)]
pub enum SessionEventDto {
    /// First event: the id to use for input, resize and Type password.
    Started(u32),
    Output(Vec<u8>),
    Exit(Option<u32>),
    Closed,
    Error(String),
}

/// What a device needs to talk to the sync server. Derived from the vault
/// master key, so every device in the vault gets the same values.
pub struct SyncIdentity {
    /// 32 hex chars; the server's id for this vault.
    pub vault_id: String,
    /// 64 hex chars; sent as X-MyTerm-Vault-Token. Never stored by the server.
    pub vault_token: String,
    /// SHA-256 of `vault_token`, registered with the server.
    pub auth_hash: String,
}

/// One record ready to upload.
pub struct SyncItem {
    /// Opaque per-record key (64 hex); hides the record id from the server.
    pub key: String,
    /// SHA-256 of the record's current plaintext encoding; the app skips
    /// uploading records whose digest it has already sent.
    pub digest: String,
    /// The record, encrypted under the vault master key.
    pub data: Vec<u8>,
}

pub struct StoreBlobs {
    /// Vault records (ciphertext) + history and audit sealed inside the vault.
    pub store: Vec<u8>,
}

/// A new master key made to revoke a lost device (see `prepare_key_rotation`).
pub struct KeyRotation {
    /// Raw new MK: pass to `apply_key_rotation`, then zero it.
    pub master_key: Vec<u8>,
    /// The new MK wrapped with the master password (new one if given).
    pub password_wrapped: Vec<u8>,
    pub kdf_salt: Vec<u8>,
    pub kdf_m_kib: u32,
    pub kdf_t: u32,
    pub kdf_p: u32,
    /// The successor vault's sync id and token hash, for the server.
    pub vault_id: String,
    pub auth_hash: String,
}

pub struct VaultSetup {
    /// MK wrapped with the master password (store next to the store blob).
    pub password_wrapped: Vec<u8>,
    pub kdf_salt: Vec<u8>,
    pub kdf_m_kib: u32,
    pub kdf_t: u32,
    pub kdf_p: u32,
    /// Raw MK for native code to wrap with the Android Keystore key.
    /// The Dart side must zero this list after handing it over.
    pub master_key_for_device_wrap: Vec<u8>,
}

pub enum AuthChoice {
    /// Use the host's stored credential (password or private key).
    Stored,
    /// Use a hardware key held by native code; callbacks below are required.
    Hardware { key_id: String, public_sec1: Vec<u8>, protection: String },
    /// A password typed at connect time for this session only (not stored).
    Password { password: Vec<u8> },
}

// ---------------------------------------------------------------- internals

struct Live {
    session: Session<ShellHandle>,
}

struct State {
    device_id: String,
    vault: Vault,
    history: HistoryStore,
    known_hosts: Vec<KnownHost>,
    audit: AuditLog,
    sessions: HashMap<u32, Live>,
    next_session: u32,
}

const K_HOST: &str = "host";
const K_GROUP: &str = "group";
const K_CRED: &str = "credential";
const K_SNIPPET: &str = "snippet";
/// Trusted host keys. Synced, so a key trusted on one device is trusted on all.
const K_KNOWN: &str = "known_host";
/// Scheduled jobs, and the results their runner writes back.
const K_JOB: &str = "job";
const K_JOB_RUN: &str = "job_run";
/// Runs kept per job: a ring of record slots, overwritten in place, so old
/// runs leave no deleted records behind to sync.
pub const JOB_RUN_SLOTS: u32 = 20;

fn s(v: &[u8]) -> String {
    String::from_utf8_lossy(v).into_owned()
}

fn opt(v: &str) -> Option<String> {
    (!v.is_empty()).then(|| v.to_string())
}

fn bool_field(v: &str) -> Option<bool> {
    match v {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn bool_str(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "1",
        Some(false) => "0",
        None => "",
    }
}

impl State {
    /// Every hop to reach `host_id`: jump hosts first (their own jump hosts
    /// before them), the host itself last.
    fn jump_path(&self, host_id: &str, groups: &HashMap<String, Group>) -> anyhow::Result<Vec<String>> {
        fn walk(st: &State, id: &str, groups: &HashMap<String, Group>, seen: &mut Vec<String>, out: &mut Vec<String>) -> anyhow::Result<()> {
            if seen.iter().any(|s| s == id) {
                anyhow::bail!("jump hosts loop back to {id}");
            }
            if seen.len() > 8 {
                anyhow::bail!("more than 8 jump hosts");
            }
            seen.push(id.to_string());
            let h = st.host(id).ok_or_else(|| anyhow::anyhow!("unknown jump host {id}"))?;
            let r = model::resolve(&st.model_host(&h), groups)?;
            for j in &r.jump_chain {
                if !out.iter().any(|o| o == j) {
                    walk(st, j, groups, seen, out)?;
                }
            }
            seen.pop();
            out.push(id.to_string());
            Ok(())
        }
        let mut out = Vec::new();
        walk(self, host_id, groups, &mut Vec::new(), &mut out)?;
        Ok(out)
    }

    /// This device's certificate key and certificate, if it has a current one.
    fn certificate_auth_parts(&self) -> Option<(Vec<u8>, String)> {
        let id = format!("certkey-{}", self.device_id);
        let key = self.vault.get(&id, "private").ok()?.to_vec();
        let cert = s(&self.vault.get(&id, "certificate").ok()?);
        let info = ssh::certificate_info(&cert).ok()?;
        (info.valid_before > now()).then_some((key, cert))
    }

    fn field(&self, id: &str, f: &str) -> String {
        self.vault.get(id, f).map(|v| s(&v)).unwrap_or_default()
    }

    /// Writes a sealed blob only when its content changed, so unchanged
    /// history isn't re-stamped (and re-uploaded by sync) on every save.
    fn put_if_changed(&mut self, kind: &str, id: &str, data: &[u8], t: u64) -> anyhow::Result<()> {
        if self.vault.get(id, "data").is_ok_and(|cur| cur.as_slice() == data) {
            return Ok(());
        }
        self.vault.put(kind, id, "data", data, t)?;
        Ok(())
    }

    /// Saves a trusted host key to the vault (one record per host + key type).
    fn put_known_host(&mut self, k: &KnownHost) -> anyhow::Result<()> {
        let id = format!("kh-{}", sha256::hex(&sha256::digest(format!("{}\0{}", k.pattern, k.key_type).as_bytes())));
        let t = now();
        for (name, value) in [
            ("pattern", k.pattern.as_bytes()),
            ("key_type", k.key_type.as_bytes()),
            ("key_blob", k.key_blob.as_slice()),
            ("approved_at", k.approved_at.to_string().as_bytes()),
            ("approved_by_device", k.approved_by_device.as_bytes()),
        ] {
            self.vault.put(K_KNOWN, &id, name, value, t)?;
        }
        Ok(())
    }

    /// Rebuilds the in-memory trusted-key list from the vault. Needs the vault
    /// unlocked; does nothing (keeps the current list) while locked.
    fn load_known_hosts(&mut self) {
        if !self.vault.is_unlocked() {
            return;
        }
        let mut list: Vec<KnownHost> = Vec::new();
        for id in self.ids_of(K_KNOWN) {
            let Ok(blob) = self.vault.get(&id, "key_blob") else { continue };
            let k = KnownHost {
                pattern: self.field(&id, "pattern"),
                key_type: self.field(&id, "key_type"),
                key_blob: blob.to_vec(),
                approved_at: self.field(&id, "approved_at").parse().unwrap_or(0),
                approved_by_device: self.field(&id, "approved_by_device"),
            };
            if !k.pattern.is_empty() {
                list.push(k);
            }
        }
        // Keys trusted this session but not yet saved stay trusted.
        for k in std::mem::take(&mut self.known_hosts) {
            if !list.iter().any(|x| x.pattern == k.pattern && x.key_type == k.key_type) {
                list.push(k);
            }
        }
        self.known_hosts = list;
    }

    fn job(&self, id: &str) -> JobDto {
        let f = |n: &str| self.field(id, n);
        let list = |n: &str| f(n).split(',').filter(|t| !t.is_empty()).map(str::to_string).collect::<Vec<_>>();
        let num = |n: &str, d: u64| f(n).parse::<u64>().unwrap_or(d);
        JobDto {
            id: id.to_string(),
            name: f("name"),
            command: f("command"),
            snippet_id: f("snippet"),
            host_ids: list("hosts"),
            tags: list("tags"),
            schedule: f("schedule"),
            runner: f("runner"),
            parallel: num("parallel", 4) as u32,
            timeout_s: num("timeout", 120) as u32,
            max_hosts: num("max_hosts", 20) as u32,
            enabled: bool_field(&f("enabled")).unwrap_or(true),
            notify: opt(&f("notify")).unwrap_or_else(|| "failures".into()),
            next_run: num("next_run", 0),
            run_now: num("run_now", 0),
        }
    }

    /// Writes a field only if its value changed (no needless sync traffic).
    fn put_field(&mut self, kind: &str, id: &str, name: &str, value: &str, t: u64) -> anyhow::Result<()> {
        if self.vault.get(id, name).map(|v| s(&v) != value).unwrap_or(true) {
            self.vault.put(kind, id, name, value.as_bytes(), t)?;
        }
        Ok(())
    }

    fn ids_of(&self, kind: &str) -> Vec<String> {
        self.vault.records().filter(|r| r.kind == kind && !r.is_deleted()).map(|r| r.id.clone()).collect()
    }

    fn host(&self, id: &str) -> Option<HostDto> {
        if !self.ids_of(K_HOST).iter().any(|h| h == id) {
            return None;
        }
        let f = |n: &str| self.field(id, n);
        Some(HostDto {
            id: id.to_string(),
            label: f("label"),
            address: f("address"),
            port: f("port").parse().ok(),
            username: f("username"),
            group_id: opt(&f("group_id")),
            credential_id: opt(&f("credential_id")),
            hardware_key_id: opt(&f("hardware_key_id")),
            tags: f("tags").split(',').filter(|t| !t.is_empty()).map(str::to_string).collect(),
            os: opt(&f("os")),
            keybar_profile_id: opt(&f("keybar_profile_id")),
            hardware_keys_only: bool_field(&f("hardware_keys_only")),
            sync_history: bool_field(&f("sync_history")),
            jump_chain: f("jump_chain").split(',').filter(|t| !t.is_empty()).map(str::to_string).collect(),
            use_certificate: bool_field(&f("use_certificate")),
            persistent: bool_field(&f("persistent")),
            health_card: bool_field(&f("health_card")),
        })
    }

    fn group(&self, id: &str) -> GroupDto {
        let f = |n: &str| self.field(id, n);
        GroupDto {
            id: id.to_string(),
            name: f("name"),
            parent_id: opt(&f("parent_id")),
            port: f("port").parse().ok(),
            username: opt(&f("username")),
            credential_id: opt(&f("credential_id")),
            hardware_keys_only: bool_field(&f("hardware_keys_only")),
        }
    }

    fn model_host(&self, h: &HostDto) -> Host {
        Host {
            id: h.id.clone(),
            label: h.label.clone(),
            address: h.address.clone(),
            group_id: h.group_id.clone(),
            tags: h.tags.clone(),
            os: h.os.clone(),
            settings: Overrides {
                port: h.port,
                identity_id: h.credential_id.clone(),
                jump_chain: (!h.jump_chain.is_empty()).then(|| h.jump_chain.clone()),
                keybar_profile_id: h.keybar_profile_id.clone(),
                hardware_keys_only: h.hardware_keys_only,
                sync_history: h.sync_history,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn model_groups(&self) -> HashMap<String, Group> {
        self.ids_of(K_GROUP)
            .into_iter()
            .map(|id| {
                let g = self.group(&id);
                let grp = Group {
                    id: g.id.clone(),
                    name: g.name,
                    parent_id: g.parent_id,
                    defaults: Overrides {
                        port: g.port,
                        identity_id: g.credential_id,
                        hardware_keys_only: g.hardware_keys_only,
                        ..Default::default()
                    },
                };
                (id, grp)
            })
            .collect()
    }

    fn cred_meta(&self, id: &str) -> Option<CredentialMeta> {
        if !self.ids_of(K_CRED).iter().any(|c| c == id) {
            return None;
        }
        let f = |n: &str| self.field(id, n);
        Some(CredentialMeta {
            id: id.to_string(),
            name: f("name"),
            confirm: match f("confirm").as_str() {
                "once" => ConfirmPolicy::OncePerSession,
                "never" => ConfirmPolicy::Never,
                _ => ConfirmPolicy::Always,
            },
            never_auto_type: f("never_auto_type") == "1",
            append_enter: f("append_enter") != "0",
        })
    }

    fn snippets(&self) -> Vec<Snippet> {
        self.ids_of(K_SNIPPET)
            .into_iter()
            .map(|id| Snippet {
                name: self.field(&id, "name"),
                body: self.field(&id, "body"),
                folder: self.field(&id, "folder"),
                host_ids: self.field(&id, "hosts").split(',').filter(|t| !t.is_empty()).map(str::to_string).collect(),
                on_connect: bool_field(&self.field(&id, "on_connect")).unwrap_or(false),
                id,
            })
            .collect()
    }
}

struct DartSigner {
    public: Vec<u8>,
    protection: Protection,
    key_id: String,
    sign: SignFn,
}

#[async_trait::async_trait]
impl AsyncDerSigner for DartSigner {
    fn public_sec1(&self) -> Vec<u8> {
        self.public.clone()
    }
    fn protection(&self) -> Protection {
        self.protection
    }
    async fn sign_der(&self, data: Vec<u8>) -> Result<Vec<u8>, String> {
        let der = (self.sign)(self.key_id.clone(), data).await;
        if der.is_empty() {
            Err("cancelled or failed".into())
        } else {
            Ok(der)
        }
    }
}

#[cfg(feature = "flutter")]
struct DartPrompt(Arc<dyn Fn(String, u16, String, String) -> DartFnFuture<bool> + Send + Sync>);

#[cfg(feature = "flutter")]
#[async_trait::async_trait]
impl HostKeyPrompt for DartPrompt {
    async fn confirm(&self, host: &str, port: u16, verdict: &Verdict) -> bool {
        let (kind, fp) = match verdict {
            Verdict::Unknown { fingerprint } => ("unknown", fingerprint.clone()),
            Verdict::NewKeyType { fingerprint, .. } => ("new_key_type", fingerprint.clone()),
            _ => return false,
        };
        (self.0)(host.to_string(), port, kind.to_string(), fp).await
    }
}

fn protection_from(s: &str) -> Protection {
    match s {
        "StrongBox" => Protection::StrongBox,
        "TEE" => Protection::Tee,
        "TPM" => Protection::Tpm,
        "Secure Enclave" => Protection::SecureEnclave,
        "Security key" => Protection::SecurityKey,
        _ => Protection::Software,
    }
}

// ---------------------------------------------------------------- API

#[frb(opaque)]
pub struct MyTerm {
    state: Arc<Mutex<State>>,
}

impl MyTerm {
    #[frb(sync)]
    pub fn new(device_id: String) -> MyTerm {
        MyTerm {
            state: Arc::new(Mutex::new(State {
                vault: Vault::new(device_id.clone()),
                history: HistoryStore::new(device_id.clone()),
                device_id,
                known_hosts: Vec::new(),
                audit: AuditLog::default(),
                sessions: HashMap::new(),
                next_session: 1,
            })),
        }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ----- vault lifecycle

    /// First run: create MK, wrap it with the master password, unlock.
    pub fn create_vault(&self, master_password: String, mobile: bool) -> anyhow::Result<VaultSetup> {
        let params = if mobile { KdfParams::mobile() } else { KdfParams::desktop() };
        let kek = vault::derive_password_key(master_password.as_bytes(), &params)?;
        let mk = MasterKey::generate();
        let wrapped = vault::wrap_master_key(&mk, &kek, "password");
        let raw = mk.expose_for_wrapping().to_vec();
        self.st().vault.unlock(mk);
        Ok(VaultSetup {
            password_wrapped: wrapped,
            kdf_salt: params.salt.to_vec(),
            kdf_m_kib: params.m_cost_kib,
            kdf_t: params.t_cost,
            kdf_p: params.p_cost,
            master_key_for_device_wrap: raw,
        })
    }

    pub fn unlock_with_password(
        &self,
        master_password: String,
        password_wrapped: Vec<u8>,
        kdf_salt: Vec<u8>,
        kdf_m_kib: u32,
        kdf_t: u32,
        kdf_p: u32,
    ) -> anyhow::Result<()> {
        let salt: [u8; 16] = kdf_salt.as_slice().try_into().map_err(|_| anyhow::anyhow!("bad salt"))?;
        let params = KdfParams { m_cost_kib: kdf_m_kib, t_cost: kdf_t, p_cost: kdf_p, salt };
        let kek = vault::derive_password_key(master_password.as_bytes(), &params)?;
        let mk = vault::unwrap_master_key(&password_wrapped, &kek, "password")?;
        let mut st = self.st();
        st.vault.unlock(mk);
        // History and trusted host keys are sealed in the vault; load them
        // as soon as they can be read.
        Self::load_history(&mut st);
        Self::load_audit(&mut st);
        st.load_known_hosts();
        Ok(())
    }

    /// Everyday unlock: native code unwrapped MK with the Keystore key after biometrics.
    pub fn unlock_with_master_key(&self, master_key: Vec<u8>) -> anyhow::Result<()> {
        let bytes: [u8; 32] = master_key.as_slice().try_into().map_err(|_| anyhow::anyhow!("bad key length"))?;
        let mut st = self.st();
        st.vault.unlock(MasterKey::from_bytes(bytes));
        Self::load_history(&mut st);
        Self::load_audit(&mut st);
        st.load_known_hosts();
        Ok(())
    }

    #[frb(sync)]
    pub fn lock(&self) {
        self.st().vault.lock();
    }

    #[frb(sync)]
    pub fn is_unlocked(&self) -> bool {
        self.st().vault.is_unlocked()
    }

    // ----- persistence

    /// Seals history and audit into the vault, then returns everything as one blob.
    pub fn export_store(&self) -> anyhow::Result<StoreBlobs> {
        let mut st = self.st();
        // Merge what is already saved before overwriting it, so history that
        // was never loaded into memory (e.g. saved before unlock finished)
        // can't be replaced by an empty copy. Merging is idempotent.
        Self::load_history(&mut st);
        Self::load_audit(&mut st);
        let device = st.device_id.clone();
        let t = now();
        // Full history stays on this device; the synced copy leaves out hosts
        // with "Sync command history" turned off (spec 8.2).
        let opted_out: Vec<String> = st
            .ids_of(K_HOST)
            .into_iter()
            .filter(|id| bool_field(&st.field(id, "sync_history")) == Some(false))
            .collect();
        let local = codec::encode_history(&st.history);
        let shared = codec::encode_history(&st.history.sync_snapshot(|h| !opted_out.iter().any(|o| o == h)));
        st.put_if_changed("history", &format!("history-local-{device}"), &local, t)?;
        st.vault.set_device_only(&format!("history-local-{device}"), true)?;
        st.put_if_changed("history", &format!("history-{device}"), &shared, t)?;
        // Audit stays on this device.
        let audit = st.audit.to_jsonl();
        st.put_if_changed("audit", &format!("audit-{device}"), audit.as_bytes(), t)?;
        st.vault.set_device_only(&format!("audit-{device}"), true)?;
        Ok(StoreBlobs { store: codec::encode_records(st.vault.records()) })
    }

    /// Loads a blob written by `export_store`. Call before unlocking or after.
    pub fn import_store(&self, store: Vec<u8>) -> anyhow::Result<()> {
        let records = codec::decode_records(&store)?;
        let mut st = self.st();
        st.vault.load(records);
        Self::load_history(&mut st);
        Self::load_audit(&mut st);
        st.load_known_hosts();
        Ok(())
    }

    /// Loads this device's saved audit log, so it carries on across restarts
    /// instead of starting empty and replacing the saved copy on next save.
    fn load_audit(st: &mut State) {
        let id = format!("audit-{}", st.device_id);
        let Ok(bytes) = st.vault.get(&id, "data") else { return };
        let (saved, broken) = AuditLog::from_jsonl(&String::from_utf8_lossy(&bytes));
        // Events recorded since unlocking are already in memory; keep
        // whichever log is longer (the saved one, unless nothing was lost).
        if saved.len() >= st.audit.len() {
            st.audit = saved;
            if let Some(seq) = broken {
                st.audit.append(now(), AuditKind::SettingChanged, None, None, &format!("saved audit log failed verification at event {seq}"));
            }
        }
    }

    fn load_history(st: &mut State) {
        let device = st.device_id.clone();
        let ids: Vec<String> = st.vault.records().filter(|r| r.kind == "history").map(|r| r.id.clone()).collect();
        for id in ids {
            if let Ok(bytes) = st.vault.get(&id, "data") {
                if let Ok(mut h) = codec::decode_history(&bytes) {
                    if id == format!("history-{device}") || id == format!("history-local-{device}") {
                        h.device_id = device.clone();
                    }
                    st.history.merge(&h);
                }
            }
        }
    }

    // ----- sync server (see server/README.md)

    /// Sync ids and token for this vault. Needs the vault unlocked.
    #[frb(sync)]
    pub fn sync_identity(&self) -> anyhow::Result<SyncIdentity> {
        let st = self.st();
        let id = st.vault.derive("sync-vault-id")?;
        let auth = st.vault.derive("sync-auth")?;
        Ok(identity_from(&id, &auth))
    }

    /// Revoking a lost device, step 1: checks the master password and makes
    /// a new master key, wrapped with `new_password` if given (else the
    /// current one). Nothing changes locally until `apply_key_rotation`, so
    /// the server can be moved to the new vault first.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_key_rotation(
        &self,
        master_password: String,
        new_password: Option<String>,
        password_wrapped: Vec<u8>,
        kdf_salt: Vec<u8>,
        kdf_m_kib: u32,
        kdf_t: u32,
        kdf_p: u32,
    ) -> anyhow::Result<KeyRotation> {
        let salt: [u8; 16] = kdf_salt.as_slice().try_into().map_err(|_| anyhow::anyhow!("bad salt"))?;
        let params = KdfParams { m_cost_kib: kdf_m_kib, t_cost: kdf_t, p_cost: kdf_p, salt };
        let kek = vault::derive_password_key(master_password.as_bytes(), &params)?;
        let current = vault::unwrap_master_key(&password_wrapped, &kek, "password")
            .map_err(|_| anyhow::anyhow!("wrong master password"))?;
        if *current.derive("sync-vault-id") != *self.st().vault.derive("sync-vault-id")? {
            anyhow::bail!("that password is for a different vault");
        }
        let password = new_password.filter(|p| !p.is_empty()).unwrap_or(master_password);
        Self::new_rotation(&password)
    }

    /// A forgotten master password: a new vault key wrapped with a new
    /// password, from a device where the vault is already unlocked (by
    /// biometrics). Then the same steps as revoking: the server's successor
    /// vault, `apply_key_rotation`, and the other devices join again.
    pub fn prepare_key_rotation_unlocked(&self, new_password: String) -> anyhow::Result<KeyRotation> {
        if new_password.chars().count() < 12 {
            anyhow::bail!("use at least 12 characters");
        }
        if !self.is_unlocked() {
            anyhow::bail!("unlock the vault first");
        }
        Self::new_rotation(&new_password)
    }

    fn new_rotation(password: &str) -> anyhow::Result<KeyRotation> {
        // Mobile parameters: every device, phones included, unwraps this copy.
        let params = KdfParams::mobile();
        let kek = vault::derive_password_key(password.as_bytes(), &params)?;
        let mk = MasterKey::generate();
        let ident = identity_from(&mk.derive("sync-vault-id"), &mk.derive("sync-auth"));
        Ok(KeyRotation {
            password_wrapped: vault::wrap_master_key(&mk, &kek, "password"),
            kdf_salt: params.salt.to_vec(),
            kdf_m_kib: params.m_cost_kib,
            kdf_t: params.t_cost,
            kdf_p: params.p_cost,
            master_key: mk.expose_for_wrapping().to_vec(),
            vault_id: ident.vault_id,
            auth_hash: ident.auth_hash,
        })
    }

    /// Revoking a lost device, step 2: re-encrypts everything on this device
    /// under the new master key from `prepare_key_rotation`.
    pub fn apply_key_rotation(&self, master_key: Vec<u8>) -> anyhow::Result<()> {
        let bytes: [u8; 32] = master_key.as_slice().try_into().map_err(|_| anyhow::anyhow!("bad key length"))?;
        let mut st = self.st();
        st.vault.rekey(MasterKey::from_bytes(bytes))?;
        Self::load_history(&mut st);
        Self::load_audit(&mut st);
        st.load_known_hosts();
        st.audit.append(now(), AuditKind::DeviceRevoked, None, None, "vault key rotated");
        Ok(())
    }

    /// Every record that may leave this device, each sealed for upload.
    /// "This device only" records (audit log, full local history, flagged
    /// credentials) are never included.
    pub fn sync_collect(&self) -> anyhow::Result<Vec<SyncItem>> {
        self.export_store()?; // seal current history into the vault first
        let st = self.st();
        let key_salt = st.vault.derive("sync-record-key")?;
        let mut out = Vec::new();
        for r in st.vault.outbound() {
            let plain = codec::encode_records(std::iter::once(r));
            let mut k = key_salt.to_vec();
            k.extend_from_slice(r.id.as_bytes());
            out.push(SyncItem {
                key: sha256::hex(&sha256::digest(&k)),
                digest: sha256::hex(&sha256::digest(&plain)),
                data: st.vault.seal_blob("sync-record", &plain)?,
            });
        }
        Ok(out)
    }

    /// Merges records pulled from the sync server (other devices' copies).
    /// Returns how many records changed locally.
    pub fn sync_apply(&self, records: Vec<Vec<u8>>) -> anyhow::Result<u32> {
        self.sync_apply_scoped(records, Vec::new())
    }

    /// `sync_apply` that leaves out records of the given kinds (a device's
    /// sync scope, e.g. a server that takes no stored credentials).
    pub fn sync_apply_scoped(&self, records: Vec<Vec<u8>>, skip_kinds: Vec<String>) -> anyhow::Result<u32> {
        let mut st = self.st();
        let mut changed = 0;
        for sealed in records {
            let plain = st.vault.open_blob("sync-record", &sealed)?;
            for r in codec::decode_records(&plain)? {
                if skip_kinds.contains(&r.kind) {
                    continue;
                }
                if st.vault.merge_remote(&r) != myterm_core::sync::Causality::Equal {
                    changed += 1;
                }
            }
        }
        if changed > 0 {
            Self::load_history(&mut st);
            Self::load_audit(&mut st);
            st.load_known_hosts();
        }
        Ok(changed)
    }

    #[allow(clippy::too_many_arguments)]
    /// Joins an existing vault (another device's) using its master password
    /// and the password-wrapped key from the sync server. This device's own
    /// hosts and credentials are re-encrypted under the joined vault's key
    /// and kept. Returns the joined master key for biometric wrapping.
    pub fn join_vault(
        &self,
        master_password: String,
        password_wrapped: Vec<u8>,
        kdf_salt: Vec<u8>,
        kdf_m_kib: u32,
        kdf_t: u32,
        kdf_p: u32,
        expected_vault_id: String,
    ) -> anyhow::Result<Vec<u8>> {
        let salt: [u8; 16] = kdf_salt.as_slice().try_into().map_err(|_| anyhow::anyhow!("bad salt"))?;
        let params = KdfParams { m_cost_kib: kdf_m_kib, t_cost: kdf_t, p_cost: kdf_p, salt };
        let kek = vault::derive_password_key(master_password.as_bytes(), &params)?;
        let mk = vault::unwrap_master_key(&password_wrapped, &kek, "password")
            .map_err(|_| anyhow::anyhow!("wrong master password for that vault"))?;
        let derived_id = sha256::hex(&mk.derive("sync-vault-id")[..16]);
        if derived_id != expected_vault_id {
            anyhow::bail!("the server's vault doesn't match that key");
        }
        let raw = mk.expose_for_wrapping().to_vec();
        let mut st = self.st();
        if st.vault.is_unlocked() {
            st.vault.rekey(mk)?;
        } else {
            st.vault.unlock(mk);
        }
        Self::load_history(&mut st);
        Self::load_audit(&mut st);
        st.load_known_hosts();
        Ok(raw)
    }

    /// Records to upload to the sync backend (ciphertext only).
    pub fn sync_outbound(&self) -> anyhow::Result<Vec<u8>> {
        let _ = self.export_store()?;
        let st = self.st();
        Ok(codec::encode_records(st.vault.outbound()))
    }

    /// Applies records downloaded from the sync backend.
    pub fn sync_inbound(&self, records: Vec<u8>) -> anyhow::Result<u32> {
        let recs = codec::decode_records(&records)?;
        let mut st = self.st();
        let mut changed = 0;
        for r in &recs {
            if st.vault.merge_remote(r) != myterm_core::sync::Causality::Equal {
                changed += 1;
            }
        }
        Self::load_history(&mut st);
        Self::load_audit(&mut st);
        Ok(changed)
    }

    // ----- hosts and groups

    pub fn upsert_host(&self, host: HostDto) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = host.id.clone();
        let fields: Vec<(&str, String)> = vec![
            ("label", host.label),
            ("address", host.address),
            ("port", host.port.map(|p| p.to_string()).unwrap_or_default()),
            ("username", host.username),
            ("group_id", host.group_id.unwrap_or_default()),
            ("credential_id", host.credential_id.unwrap_or_default()),
            ("hardware_key_id", host.hardware_key_id.unwrap_or_default()),
            ("tags", host.tags.join(",")),
            ("os", host.os.unwrap_or_default()),
            ("keybar_profile_id", host.keybar_profile_id.unwrap_or_default()),
            ("hardware_keys_only", bool_str(host.hardware_keys_only).into()),
            ("sync_history", bool_str(host.sync_history).into()),
            ("jump_chain", host.jump_chain.join(",")),
            ("use_certificate", bool_str(host.use_certificate).into()),
            ("persistent", bool_str(host.persistent).into()),
            ("health_card", bool_str(host.health_card).into()),
        ];
        for (name, value) in fields {
            if st.vault.get(&id, name).map(|v| s(&v) != value).unwrap_or(true) {
                st.vault.put(K_HOST, &id, name, value.as_bytes(), t)?;
            }
        }
        Ok(())
    }

    #[frb(sync)]
    pub fn list_hosts(&self) -> Vec<HostDto> {
        let st = self.st();
        let mut hosts: Vec<HostDto> = st.ids_of(K_HOST).iter().filter_map(|id| st.host(id)).collect();
        hosts.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
        hosts
    }

    pub fn delete_host(&self, host_id: String) -> anyhow::Result<()> {
        Ok(self.st().vault.delete(&host_id, now())?)
    }

    pub fn upsert_group(&self, group: GroupDto) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = group.id.clone();
        for (name, value) in [
            ("name", group.name),
            ("parent_id", group.parent_id.unwrap_or_default()),
            ("port", group.port.map(|p| p.to_string()).unwrap_or_default()),
            ("username", group.username.unwrap_or_default()),
            ("credential_id", group.credential_id.unwrap_or_default()),
            ("hardware_keys_only", bool_str(group.hardware_keys_only).into()),
        ] {
            st.vault.put(K_GROUP, &id, name, value.as_bytes(), t)?;
        }
        Ok(())
    }

    #[frb(sync)]
    pub fn list_groups(&self) -> Vec<GroupDto> {
        let st = self.st();
        st.ids_of(K_GROUP).iter().map(|id| st.group(id)).collect()
    }

    // ----- credentials (secrets never come back out to Dart)

    pub fn put_credential(&self, cred: CredentialDto, secret: Vec<u8>) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = cred.id.clone();
        let secret = SecretBuf::new(secret);
        st.vault.put(K_CRED, &id, vault::SECRET_FIELD, secret.expose(), t)?;
        let kind = match cred.kind {
            CredentialKind::Password => "password",
            CredentialKind::PrivateKey => "private_key",
        };
        let confirm = match cred.confirm {
            ConfirmDto::Always => "always",
            ConfirmDto::OncePerSession => "once",
            ConfirmDto::Never => "never",
        };
        for (name, value) in [
            ("name", cred.name.as_str()),
            ("kind", kind),
            ("confirm", confirm),
            ("never_auto_type", if cred.never_auto_type { "1" } else { "0" }),
            ("append_enter", if cred.append_enter { "1" } else { "0" }),
        ] {
            st.vault.put(K_CRED, &id, name, value.as_bytes(), t)?;
        }
        st.vault.set_device_only(&id, cred.device_only)?;
        Ok(())
    }

    #[frb(sync)]
    pub fn list_credentials(&self) -> Vec<CredentialDto> {
        let st = self.st();
        st.ids_of(K_CRED)
            .iter()
            .filter_map(|id| {
                let m = st.cred_meta(id)?;
                let device_only = st.vault.records().any(|r| &r.id == id && r.device_only);
                Some(CredentialDto {
                    id: m.id,
                    name: m.name,
                    kind: if st.field(id, "kind") == "private_key" { CredentialKind::PrivateKey } else { CredentialKind::Password },
                    confirm: match m.confirm {
                        ConfirmPolicy::Always => ConfirmDto::Always,
                        ConfirmPolicy::OncePerSession => ConfirmDto::OncePerSession,
                        ConfirmPolicy::Never => ConfirmDto::Never,
                    },
                    never_auto_type: m.never_auto_type,
                    append_enter: m.append_enter,
                    device_only,
                })
            })
            .collect()
    }

    /// True when the host (or its group) has a saved password or key, so the
    /// app can ask for a password before connecting when it doesn't.
    #[frb(sync)]
    pub fn host_has_credential(&self, host_id: String) -> bool {
        let st = self.st();
        let Some(h) = st.host(&host_id) else { return false };
        model::resolve(&st.model_host(&h), &st.model_groups())
            .ok()
            .and_then(|r| r.identity_id)
            .is_some_and(|id| st.cred_meta(&id).is_some())
    }

    // ----- snippets and key bar

    /// Saves a snippet. Each field is its own synced record, so devices on an
    /// older version keep the folder, hosts and run-on-connect setting when
    /// they edit the name or body.
    pub fn upsert_snippet(&self, snippet: SnippetDto) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = snippet.id.clone();
        let fields: Vec<(&str, String)> = vec![
            ("name", snippet.name),
            ("body", snippet.body),
            ("folder", snippet.folder.trim().trim_matches('/').to_string()),
            ("hosts", snippet.host_ids.join(",")),
            ("on_connect", if snippet.on_connect { "1".into() } else { String::new() }),
        ];
        for (name, value) in fields {
            if st.vault.get(&id, name).map(|v| s(&v) != value).unwrap_or(true) {
                st.vault.put(K_SNIPPET, &id, name, value.as_bytes(), t)?;
            }
        }
        Ok(())
    }

    pub fn delete_snippet(&self, snippet_id: String) -> anyhow::Result<()> {
        Ok(self.st().vault.delete(&snippet_id, now())?)
    }

    #[frb(sync)]
    pub fn list_snippets(&self) -> Vec<SnippetDto> {
        let mut out: Vec<SnippetDto> = self.st().snippets().into_iter().map(snippet_dto).collect();
        out.sort_by(|a, b| (a.folder.to_lowercase(), a.name.to_lowercase()).cmp(&(b.folder.to_lowercase(), b.name.to_lowercase())));
        out
    }

    /// The snippets to run when a session to this host connects.
    #[frb(sync)]
    pub fn on_connect_snippets(&self, host_id: String) -> Vec<SnippetDto> {
        self.st()
            .snippets()
            .into_iter()
            .filter(|s| s.on_connect && s.applies_to(&host_id) && !s.body.trim().is_empty())
            .map(snippet_dto)
            .collect()
    }

    // ----- scheduled jobs

    #[frb(sync)]
    pub fn list_jobs(&self) -> Vec<JobDto> {
        let st = self.st();
        let mut out: Vec<JobDto> = st.ids_of(K_JOB).iter().map(|id| st.job(id)).collect();
        out.sort_by_key(|j| j.name.to_lowercase());
        out
    }

    pub fn upsert_job(&self, job: JobDto) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = job.id.clone();
        let fields: Vec<(&str, String)> = vec![
            ("name", job.name),
            ("command", job.command),
            ("snippet", job.snippet_id),
            ("hosts", job.host_ids.join(",")),
            ("tags", job.tags.join(",")),
            ("schedule", job.schedule.trim().to_string()),
            ("runner", job.runner),
            ("parallel", job.parallel.max(1).to_string()),
            ("timeout", job.timeout_s.max(1).to_string()),
            ("max_hosts", job.max_hosts.max(1).to_string()),
            ("enabled", if job.enabled { "1".into() } else { "0".into() }),
            ("notify", job.notify),
        ];
        for (name, value) in fields {
            st.put_field(K_JOB, &id, name, &value, t)?;
        }
        Ok(())
    }

    /// Deletes a job and its runs.
    pub fn delete_job(&self, job_id: String) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        for slot in 0..JOB_RUN_SLOTS {
            let rid = job_run_id(&job_id, slot);
            if st.ids_of(K_JOB_RUN).contains(&rid) {
                st.vault.delete(&rid, t)?;
            }
        }
        Ok(st.vault.delete(&job_id, t)?)
    }

    /// Asks the job's runner to run it once now (if it's approved there).
    pub fn request_job_run(&self, job_id: String) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        st.put_field(K_JOB, &job_id, "run_now", &t.to_string(), t)
    }

    /// Runner only: the next run time shown in the apps (0 = none).
    pub fn set_job_next_run(&self, job_id: String, next_run: u64) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        st.put_field(K_JOB, &job_id, "next_run", &next_run.to_string(), t)
    }

    /// Runner only: stores a run in its slot of the job's ring.
    pub fn put_job_run(&self, job_id: String, slot: u32, data: String) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let rid = job_run_id(&job_id, slot % JOB_RUN_SLOTS);
        st.put_field(K_JOB_RUN, &rid, "job", &job_id, t)?;
        st.put_field(K_JOB_RUN, &rid, "data", &data, t)
    }

    /// A job's runs, in slot order (the runner's JSON says when each ran).
    #[frb(sync)]
    pub fn list_job_runs(&self, job_id: String) -> Vec<JobRunDto> {
        let st = self.st();
        (0..JOB_RUN_SLOTS)
            .filter_map(|slot| {
                let rid = job_run_id(&job_id, slot);
                let data = st.field(&rid, "data");
                (!data.is_empty() && st.field(&rid, "job") == job_id).then(|| JobRunDto { job_id: job_id.clone(), slot, data })
            })
            .collect()
    }

    /// What a job runs now: its command (a snippet's body), its hosts with
    /// their routes, and the hash its approval covers. Errors say why it
    /// can't run at all.
    #[frb(sync)]
    pub fn plan_job(&self, job: JobDto) -> anyhow::Result<JobPlanDto> {
        let command = if job.snippet_id.is_empty() {
            job.command.clone()
        } else {
            let s = self.list_snippets().into_iter().find(|s| s.id == job.snippet_id).ok_or_else(|| anyhow::anyhow!("its snippet was deleted"))?;
            if !s.params.is_empty() {
                anyhow::bail!("its snippet asks for values ({{{{{}}}}}), which a scheduled job can't give", s.params.join("}}, {{"));
            }
            s.body
        };
        if command.trim().is_empty() {
            anyhow::bail!("it has no command");
        }
        let schedule = job.schedule.trim().to_string();
        let repeating = !schedule.starts_with("once:");
        let all = self.list_hosts();
        let mut picked: Vec<&HostDto> = Vec::new();
        for id in &job.host_ids {
            if let Some(h) = all.iter().find(|h| &h.id == id) {
                if !picked.iter().any(|x| x.id == h.id) {
                    picked.push(h);
                }
            }
        }
        for t in &job.tags {
            let t = t.to_lowercase();
            for h in all.iter().filter(|h| h.tags.iter().any(|x| x.to_lowercase() == t)) {
                if !picked.iter().any(|x| x.id == h.id) {
                    picked.push(h);
                }
            }
        }
        if picked.is_empty() {
            anyhow::bail!("none of its hosts exist any more");
        }
        if picked.len() as u32 > job.max_hosts.max(1) {
            anyhow::bail!("it reaches {} hosts, more than its limit of {}", picked.len(), job.max_hosts);
        }
        let mut hosts = Vec::new();
        for h in picked {
            hosts.push(JobPlanHostDto {
                id: h.id.clone(),
                label: if h.label.is_empty() { h.address.clone() } else { h.label.clone() },
                route: self.host_route(h.id.clone())?.join(">"),
                certificate: h.use_certificate == Some(true),
            });
        }
        let core = myterm_core::sha256::hex(&myterm_core::sha256::digest(format!("myterm-job-v1\n{command}\n{schedule}\n{}", job.runner).as_bytes()));
        Ok(JobPlanDto { command, hosts, core, repeating, max_approval_s: if repeating { JOB_REPEAT_MAX_S } else { JOB_ONEOFF_MAX_S } })
    }

    /// Phone approval, step 1: what to sign to approve `job_id` from
    /// `approved_at` until `expires_at` (unix seconds).
    #[frb(sync)]
    pub fn prepare_job_approval(&self, job_id: String, approved_at: i64, expires_at: i64) -> anyhow::Result<JobApprovalRequestDto> {
        let job = self.list_jobs().into_iter().find(|j| j.id == job_id).ok_or_else(|| anyhow::anyhow!("no such job"))?;
        let plan = self.plan_job(job.clone())?;
        if expires_at <= approved_at || expires_at - approved_at > plan.max_approval_s {
            anyhow::bail!("{} jobs can be approved for at most {}", if plan.repeating { "repeating" } else { "one-off" }, if plan.repeating { "365 days" } else { "96 hours" });
        }
        let hosts: std::collections::BTreeMap<String, String> = plan.hosts.iter().map(|h| (h.id.clone(), h.route.clone())).collect();
        let message = job_approval_message(&job.id, &job.runner, &plan.core, &hosts, approved_at, expires_at);
        let payload = serde_json::json!({
            "job": job.id, "name": job.name, "runner": job.runner, "core": plan.core, "hosts": hosts,
            "approved_at": approved_at, "expires_at": expires_at, "approver": self.st().device_id,
        });
        Ok(JobApprovalRequestDto { payload: payload.to_string(), message })
    }

    /// Phone approval, step 2: stores the signed approval (DER ECDSA
    /// signature by this device's approval key) for the runner to check.
    pub fn record_job_approval(&self, payload: String, signature: Vec<u8>) -> anyhow::Result<()> {
        let mut v: serde_json::Value = serde_json::from_str(&payload)?;
        if job_approval_message_of(&v).is_none() || signature.is_empty() {
            anyhow::bail!("not an approval");
        }
        v["sig"] = serde_json::json!(myterm_core::sha256::hex(&signature));
        let job = v["job"].as_str().unwrap_or_default().to_string();
        let name = v["name"].as_str().unwrap_or_default().to_string();
        let until = v["expires_at"].as_i64().unwrap_or(0);
        {
            let mut st = self.st();
            let t = now();
            let id = format!("{job}.approval");
            st.put_field(K_JOB_APPROVAL, &id, "job", &job, t)?;
            st.put_field(K_JOB_APPROVAL, &id, "data", &v.to_string(), t)?;
        }
        self.audit_job(true, name, format!("approved on this device until {until} (unix time)"));
        Ok(())
    }

    /// Withdraws a job's approval (from any device): its runner stops
    /// running it, including an approval made on the runner itself.
    pub fn withdraw_job_approval(&self, job_id: String) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = format!("{job_id}.approval");
        st.put_field(K_JOB_APPROVAL, &id, "job", &job_id, t)?;
        st.put_field(K_JOB_APPROVAL, &id, "revoked", &t.to_string(), t)
    }

    /// The synced (signed) approval of a job, as JSON, and when it was
    /// last withdrawn (0 = never).
    #[frb(ignore)]
    pub fn job_approval(&self, job_id: String) -> (Option<serde_json::Value>, i64) {
        let st = self.st();
        let id = format!("{job_id}.approval");
        if st.field(&id, "job") != job_id {
            return (None, 0);
        }
        let v = serde_json::from_str::<serde_json::Value>(&st.field(&id, "data")).ok().filter(|v| v["job"].as_str() == Some(job_id.as_str()));
        (v, st.field(&id, "revoked").parse().unwrap_or(0))
    }

    /// Publishes this device's approval key, so runners can be told to trust it.
    pub fn publish_approval_key(&self, public_sec1: Vec<u8>, protection: String, name: String) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = format!("approvalkey-{}", st.device_id);
        let device = st.device_id.clone();
        st.put_field(K_APPROVAL_KEY, &id, "device", &device, t)?;
        st.put_field(K_APPROVAL_KEY, &id, "public", &myterm_core::sha256::hex(&public_sec1), t)?;
        st.put_field(K_APPROVAL_KEY, &id, "protection", &protection, t)?;
        st.put_field(K_APPROVAL_KEY, &id, "name", &name, t)
    }

    #[frb(sync)]
    pub fn list_approval_keys(&self) -> Vec<ApprovalKeyDto> {
        let st = self.st();
        st.ids_of(K_APPROVAL_KEY)
            .iter()
            .filter_map(|id| {
                let public_sec1 = unhex(&st.field(id, "public"))?;
                (public_sec1.len() == 65).then(|| ApprovalKeyDto {
                    device_id: st.field(id, "device"),
                    name: st.field(id, "name"),
                    fingerprint: approval_key_fingerprint_of(&public_sec1),
                    public_sec1,
                    protection: st.field(id, "protection"),
                })
            })
            .collect()
    }

    #[frb(sync)]
    pub fn approval_key_fingerprint(&self, public_sec1: Vec<u8>) -> String {
        approval_key_fingerprint_of(&public_sec1)
    }

    /// Runner only: the job's state for the apps (JSON: state, detail,
    /// until, by), written when it changes.
    pub fn set_job_status(&self, job_id: String, status: String) -> anyhow::Result<()> {
        let mut st = self.st();
        let t = now();
        let id = format!("{job_id}.status");
        st.put_field(K_JOB_STATUS, &id, "job", &job_id, t)?;
        st.put_field(K_JOB_STATUS, &id, "data", &status, t)
    }

    /// The runner's last word on a job (JSON), or "" before it has seen it.
    #[frb(sync)]
    pub fn job_status(&self, job_id: String) -> String {
        let st = self.st();
        let id = format!("{job_id}.status");
        if st.field(&id, "job") == job_id { st.field(&id, "data") } else { String::new() }
    }

    /// Where a host is really reached: `user@address:port` for each hop,
    /// jump hosts first. A job's approval covers these, so editing a host's
    /// address, user or jump host means approving the job again.
    #[frb(ignore)]
    pub fn host_route(&self, host_id: String) -> anyhow::Result<Vec<String>> {
        let st = self.st();
        let groups = st.model_groups();
        let mut out = Vec::new();
        for hid in st.jump_path(&host_id, &groups)? {
            let h = st.host(&hid).ok_or_else(|| anyhow::anyhow!("unknown host {hid}"))?;
            let r = model::resolve(&st.model_host(&h), &groups)?;
            let user = if h.username.is_empty() {
                r.group_path.iter().find_map(|g| st.group(g).username).unwrap_or_else(|| "root".into())
            } else {
                h.username.clone()
            };
            out.push(format!("{user}@{}:{}", r.address, r.port));
        }
        Ok(out)
    }

    /// Records a job event in this device's audit log.
    #[frb(ignore)]
    pub fn audit_job(&self, approved: bool, job_name: String, detail: String) {
        let kind = if approved { AuditKind::JobApproved } else { AuditKind::JobRun };
        self.st().audit.append(now(), kind, None, None, &format!("{job_name}: {detail}"));
    }

    /// Records that a run-on-connect snippet ran in a session.
    #[frb(sync)]
    pub fn audit_snippet_run(&self, host_id: String, snippet_name: String) {
        self.st().audit.append(now(), AuditKind::SnippetRun, Some(&host_id), None, &snippet_name);
    }

    /// Runs the health check on its own channel of this session's connection
    /// (nothing is typed into the shell) and reads the result.
    pub async fn host_health(&self, session_id: u32) -> anyhow::Result<HealthDto> {
        let handle = {
            let mut st = self.st();
            let live = st.sessions.get_mut(&session_id).ok_or_else(|| anyhow::anyhow!("no session"))?;
            live.session.channel_mut().clone()
        };
        let (_, out) = rt()
            .spawn(async move { handle.exec(health::CHECK, 16 * 1024, std::time::Duration::from_secs(20)).await })
            .await??;
        let h = health::parse(&String::from_utf8_lossy(&out));
        Ok(HealthDto {
            uptime: h.uptime,
            load: h.load.map(|l| l.to_vec()),
            disk_used_percent: h.disk_used_percent,
            disk_free: h.disk_free_bytes.map(health::human_bytes),
            updates: h.updates,
        })
    }

    #[frb(sync)]
    pub fn render_snippet(&self, snippet_id: String, values: HashMap<String, String>) -> Option<String> {
        self.st().snippets().into_iter().find(|s| s.id == snippet_id).map(|s| s.render(&values))
    }

    #[frb(sync)]
    pub fn builtin_keybars(&self) -> Vec<KeybarDto> {
        keybar::builtin_profiles()
            .into_iter()
            .map(|p| KeybarDto {
                id: p.id,
                name: p.name,
                rows: p
                    .rows
                    .into_iter()
                    .map(|row| {
                        row.into_iter()
                            .map(|k| KeyDto {
                                label: k.label,
                                action: match k.action {
                                    KeyAction::Sequence(seq) => KeyActionDto::Bytes(keybar::encode_sequence(&seq).unwrap_or_default()),
                                    KeyAction::Text(t) => KeyActionDto::Bytes(t.into_bytes()),
                                    KeyAction::Snippet(id) => KeyActionDto::Snippet(id),
                                    KeyAction::TypePassword { credential_id } => KeyActionDto::TypePassword(credential_id),
                                },
                            })
                            .collect()
                    })
                    .collect(),
            })
            .collect()
    }

    #[frb(sync)]
    pub fn encode_keys(&self, sequence: String) -> anyhow::Result<Vec<u8>> {
        Ok(keybar::encode_sequence(&sequence)?)
    }

    // ----- hardware keys

    /// authorized_keys line for a hardware key created by native code.
    #[frb(sync)]
    pub fn hardware_public_key_line(&self, public_sec1: Vec<u8>, comment: String) -> anyhow::Result<String> {
        let blob = sshkey::ecdsa_p256_blob(&public_sec1)?;
        Ok(sshkey::authorized_keys_line(&blob, &comment)?)
    }

    #[frb(sync)]
    pub fn hardware_key_fingerprint(&self, public_sec1: Vec<u8>) -> anyhow::Result<String> {
        Ok(sshkey::fingerprint_sha256(&sshkey::ecdsa_p256_blob(&public_sec1)?))
    }

    // ----- sessions

    /// Connects to a host and opens a shell. Dart receives a stream:
    /// `Started(id)`, then `Output`... and finally `Closed`, or `Error`.
    #[cfg(feature = "flutter")]
    #[allow(clippy::too_many_arguments)]
    pub async fn connect(
        &self,
        host_id: String,
        cols: u32,
        rows: u32,
        auth: AuthChoice,
        tmux_session: Option<String>,
        events: StreamSink<SessionEventDto>,
        confirm_host_key: impl Fn(String, u16, String, String) -> DartFnFuture<bool> + Send + Sync + 'static,
        hardware_sign: impl Fn(String, Vec<u8>) -> DartFnFuture<Vec<u8>> + Send + Sync + 'static,
    ) -> anyhow::Result<()> {
        let sink = events.clone();
        let events: EventFn = Arc::new(move |e| {
            let _ = sink.add(e);
        });
        let prompt: Arc<dyn HostKeyPrompt> = Arc::new(DartPrompt(Arc::new(confirm_host_key)));
        self.connect_native(host_id, cols, rows, auth, tmux_session.as_deref().map(tmux_command), events, prompt, Arc::new(hardware_sign))
            .await
    }

    /// `connect` for Rust callers (the Linux command line): events through a
    /// callback, host keys through any [`HostKeyPrompt`]. `command` runs
    /// instead of a login shell (see [`tmux_command`]). Errors arrive as
    /// [`SessionEventDto::Error`].
    #[frb(ignore)]
    #[allow(clippy::too_many_arguments)]
    pub async fn connect_native(
        &self,
        host_id: String,
        cols: u32,
        rows: u32,
        auth: AuthChoice,
        command: Option<String>,
        events: EventFn,
        prompt: Arc<dyn HostKeyPrompt>,
        sign: SignFn,
    ) -> anyhow::Result<()> {
        if let Err(e) = self.connect_inner(host_id, cols, rows, auth, command, &events, prompt, sign).await {
            events(SessionEventDto::Error(e.to_string()));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_inner(
        &self,
        host_id: String,
        cols: u32,
        rows: u32,
        auth: AuthChoice,
        command: Option<String>,
        events: &EventFn,
        prompt: Arc<dyn HostKeyPrompt>,
        sign: SignFn,
    ) -> anyhow::Result<()> {
        let (opts, final_host_id) = {
            let st = self.st();
            let groups = st.model_groups();
            st.host(&host_id).ok_or_else(|| anyhow::anyhow!("unknown host"))?;
            let chain_ids = st.jump_path(&host_id, &groups)?;
            let cert = st.certificate_auth_parts();
            let mut chain = Vec::new();
            for (i, hid) in chain_ids.iter().enumerate() {
                let is_last = i == chain_ids.len() - 1;
                let h = st.host(hid).ok_or_else(|| anyhow::anyhow!("unknown jump host {hid}"))?;
                let r = model::resolve(&st.model_host(&h), &groups)?;
                let user = if h.username.is_empty() {
                    r.group_path.iter().find_map(|g| st.group(g).username).unwrap_or_else(|| "root".into())
                } else {
                    h.username.clone()
                };
                let auth = match (&auth, is_last) {
                    (AuthChoice::Hardware { key_id, public_sec1, protection }, true) => Auth::Hardware(Arc::new(DartSigner {
                        public: public_sec1.clone(),
                        protection: protection_from(protection),
                        key_id: key_id.clone(),
                        sign: sign.clone(),
                    })),
                    (AuthChoice::Password { password }, true) => Auth::Password(SecretBuf::new(password.clone())),
                    _ if h.use_certificate == Some(true) => {
                        let (key, certificate) = cert.clone().ok_or_else(|| {
                            anyhow::anyhow!("{} signs in with a MyTerm certificate, but this device has none yet: check Settings > Sync", h.label)
                        })?;
                        Auth::Certificate { openssh: SecretBuf::new(key), certificate }
                    }
                    _ => {
                        let cred_id = r
                            .identity_id
                            .clone()
                            .ok_or_else(|| anyhow::anyhow!("no saved password or key for {}", h.label))?;
                        let secret = st.vault.secret(&cred_id)?;
                        if st.field(&cred_id, "kind") == "private_key" {
                            Auth::PrivateKey { openssh: secret, passphrase: None }
                        } else {
                            Auth::Password(secret)
                        }
                    }
                };
                chain.push(Target { host: r.address, port: r.port, user, auth, hardware_keys_only: r.hardware_keys_only });
            }
            (
                ConnectOptions {
                    chain,
                    known_hosts: st.known_hosts.clone(),
                    prompt,
                    device_id: st.device_id.clone(),
                    now_unix: now(),
                    cols,
                    rows,
                    term: "xterm-256color".into(),
                    command,
                },
                host_id.clone(),
            )
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        let connected = rt().spawn(ssh::open_shell(opts, tx)).await?;
        let (handle, approved) = match connected {
            Ok(v) => v,
            Err(e) => {
                let mut st = self.st();
                if let ssh::SshError::HostKeyRejected { .. } = e {
                    st.audit.append(now(), AuditKind::HostKeyChangedRejected, Some(&final_host_id), None, &e.to_string());
                }
                return Err(e.into());
            }
        };

        let id = {
            let mut st = self.st();
            for k in approved {
                st.audit.append(now(), AuditKind::HostKeyApproved, Some(&final_host_id), None, &k.pattern);
                // Persist, or the host is "unknown" again after a restart.
                if let Err(e) = st.put_known_host(&k) {
                    st.audit.append(now(), AuditKind::SettingChanged, Some(&final_host_id), None, &format!("could not save host key: {e}"));
                }
                st.known_hosts.retain(|x| !(x.pattern == k.pattern && x.key_type == k.key_type));
                st.known_hosts.push(k);
            }
            st.audit.append(now(), AuditKind::Connect, Some(&final_host_id), None, "");
            let id = st.next_session;
            st.next_session += 1;
            st.sessions.insert(id, Live { session: Session::new(final_host_id.clone(), handle) });
            id
        };

        events(SessionEventDto::Started(id));
        let state = self.state.clone();
        let events = events.clone();
        rt().spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    Event::Output(bytes) => {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        let st = &mut *guard;
                        if let Some(l) = st.sessions.get_mut(&id) {
                            l.session.on_output(&bytes);
                            // Combined `cd`s seen via the prompt (cdtrack).
                            let ctx = RecordContext { incognito: l.session.incognito, prompt: None };
                            let host = l.session.host_id.clone();
                            for cmd in l.session.take_derived() {
                                let _ = st.history.record(&host, &cmd, now(), ctx);
                            }
                        }
                        drop(guard);
                        events(SessionEventDto::Output(bytes));
                    }
                    Event::Exit(code) => {
                        events(SessionEventDto::Exit(code));
                    }
                    Event::Closed => break,
                }
            }
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(l) = st.sessions.remove(&id) {
                let host = l.session.host_id.clone();
                st.audit.append(now(), AuditKind::Disconnect, Some(&host), None, "");
            }
            events(SessionEventDto::Closed);
        });
        Ok(())
    }

    /// Keystrokes from the terminal view or key bar.
    #[frb(sync)]
    pub fn send_input(&self, session_id: u32, data: Vec<u8>) -> anyhow::Result<()> {
        let mut st = self.st();
        let st = &mut *st;
        let live = st.sessions.get_mut(&session_id).ok_or_else(|| anyhow::anyhow!("no session"))?;
        if let Some(cmd) = live.session.on_input(&data)? {
            if cmd.reliable {
                let host = live.session.host_id.clone();
                let ctx = RecordContext { incognito: live.session.incognito, prompt: Some(cmd.prompt) };
                let _ = st.history.record(&host, &cmd.line, now(), ctx);
            }
        }
        // Combined `cd`s from typed commands (cdtrack fallback mode).
        let ctx = RecordContext { incognito: live.session.incognito, prompt: None };
        let host = live.session.host_id.clone();
        for cmd in live.session.take_derived() {
            let _ = st.history.record(&host, &cmd, now(), ctx);
        }
        Ok(())
    }

    #[frb(sync)]
    pub fn resize(&self, session_id: u32, cols: u32, rows: u32) {
        if let Some(l) = self.st().sessions.get_mut(&session_id) {
            l.session.channel_mut().resize(cols, rows);
        }
    }

    #[frb(sync)]
    pub fn disconnect(&self, session_id: u32) {
        if let Some(l) = self.st().sessions.get_mut(&session_id) {
            l.session.channel_mut().close();
        }
    }

    #[frb(sync)]
    pub fn set_incognito(&self, session_id: u32, incognito: bool) {
        if let Some(l) = self.st().sessions.get_mut(&session_id) {
            l.session.incognito = incognito;
        }
    }

    /// Autocomplete suggestions for what's typed so far in a session.
    #[frb(sync)]
    pub fn suggest(&self, session_id: u32, limit: u32) -> Vec<SuggestionDto> {
        let st = self.st();
        let Some(live) = st.sessions.get(&session_id) else { return Vec::new() };
        let line = live.session.current_line();
        let host_id = live.session.host_id.clone();
        let hosts: Vec<Host> = st.ids_of(K_HOST).iter().filter_map(|id| st.host(id)).map(|h| st.model_host(&h)).collect();
        // History is shared across hosts: hosts in the same group or with the
        // same OS come first, then every other host's history.
        let mut related = hosts.iter().find(|h| h.id == host_id).map(|h| model::related_hosts(h, &hosts)).unwrap_or_default();
        for other in st.history.host_ids() {
            if other != host_id && !related.iter().any(|r| r == other) {
                related.push(other.to_string());
            }
        }
        let input = CompletionInput { host_id: &host_id, related_hosts: &related, line: &line, now: now(), limit: limit as usize };
        // Only this host's snippets (and those for every host).
        let snippets: Vec<Snippet> = st.snippets().into_iter().filter(|s| s.applies_to(&host_id)).collect();
        completion::suggest(&input, &snippets, &st.history, completion::BUILTIN_SPECS, None)
            .into_iter()
            .map(|s| SuggestionDto {
                line: s.line,
                source: format!("{:?}", s.source),
                snippet_id: s.snippet_id,
            })
            .collect()
    }

    #[frb(sync)]
    pub fn accept_suggestion(&self, session_id: u32, line: String) -> anyhow::Result<()> {
        let mut st = self.st();
        let live = st.sessions.get_mut(&session_id).ok_or_else(|| anyhow::anyhow!("no session"))?;
        live.session.accept_suggestion(&line)?;
        Ok(())
    }

    /// Spec 3.5 C. Call with confirmed=false first; on NeedConfirmation run the
    /// biometric prompt and call again with confirmed=true.
    #[frb(sync)]
    pub fn type_password(
        &self,
        session_id: u32,
        credential_id: Option<String>,
        override_prompt: bool,
        confirmed: bool,
    ) -> anyhow::Result<InjectDto> {
        let mut st = self.st();
        let st = &mut *st;
        let host_id = st.sessions.get(&session_id).ok_or_else(|| anyhow::anyhow!("no session"))?.session.host_id.clone();
        let cred_id = match credential_id {
            Some(c) => c,
            None => {
                let h = st.host(&host_id).ok_or_else(|| anyhow::anyhow!("unknown host"))?;
                let r = model::resolve(&st.model_host(&h), &st.model_groups())?;
                r.identity_id.ok_or_else(|| anyhow::anyhow!("host has no stored password"))?
            }
        };
        let meta = st.cred_meta(&cred_id).ok_or_else(|| anyhow::anyhow!("unknown credential"))?;
        let vault = &st.vault;
        let live = st.sessions.get_mut(&session_id).ok_or_else(|| anyhow::anyhow!("no session"))?;
        let (decision, audit) = live.session.type_password(&meta, override_prompt, confirmed, now(), || {
            vault.secret(&cred_id).map_err(|e| std::io::Error::other(e.to_string()))
        })?;
        if let Some(a) = audit {
            st.audit.append(a.at_unix, AuditKind::CredentialTyped, Some(&a.host_id), Some(&a.credential_id), &format!("{:?}", a.prompt));
        }
        Ok(match decision {
            InjectDecision::Proceed => InjectDto::Proceeded,
            InjectDecision::NeedConfirmation => InjectDto::NeedConfirmation,
            InjectDecision::AskOverride => InjectDto::AskOverride,
            InjectDecision::Refuse(Refusal::NeverAutoType) => InjectDto::RefusedNeverAutoType,
            InjectDecision::Refuse(Refusal::WrongPromptKind) => InjectDto::RefusedOneTimeCode,
        })
    }

    // ----- audit

    pub fn export_audit_jsonl(&self) -> String {
        self.st().audit.to_jsonl()
    }

    // ----- SSH certificates (signed by the sync server's CA)

    /// This device's public key for SSH certificates, created on first use.
    /// The private key never leaves the device (not synced).
    pub fn certificate_public_key(&self, comment: String) -> anyhow::Result<String> {
        let mut st = self.st();
        let id = format!("certkey-{}", st.device_id);
        if let Ok(p) = st.vault.get(&id, "public") {
            return Ok(s(&p));
        }
        let (private, public) = ssh::new_certificate_key(&comment)?;
        let t = now();
        st.vault.put("certkey", &id, "private", private.expose(), t)?;
        st.vault.put("certkey", &id, "public", public.as_bytes(), t)?;
        st.vault.set_device_only(&id, true)?;
        Ok(public)
    }

    /// Stores a certificate from the server after checking it's for this
    /// device's key.
    pub fn set_ssh_certificate(&self, certificate: String) -> anyhow::Result<CertificateDto> {
        let info = ssh::certificate_info(&certificate)?;
        let mut st = self.st();
        let id = format!("certkey-{}", st.device_id);
        let public = s(&st.vault.get(&id, "public").map_err(|_| anyhow::anyhow!("no certificate key on this device"))?);
        let two = |l: &str| l.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        if two(&public) != two(&info.public_key) {
            anyhow::bail!("that certificate is for a different key");
        }
        st.vault.put("certkey", &id, "certificate", certificate.trim().as_bytes(), now())?;
        st.audit.append(now(), AuditKind::KeyEnrolled, None, None, &format!("ssh certificate {} until {}", info.key_id, info.valid_before));
        Ok(cert_dto(info))
    }

    /// This device's current certificate, if any (expired ones included).
    #[frb(sync)]
    pub fn ssh_certificate(&self) -> Option<CertificateDto> {
        let st = self.st();
        let id = format!("certkey-{}", st.device_id);
        let cert = s(&st.vault.get(&id, "certificate").ok()?);
        ssh::certificate_info(&cert).ok().map(cert_dto)
    }

    /// Records a sync outcome in the audit log (counts and errors only).
    pub fn audit_sync(&self, detail: String) {
        self.st().audit.append(now(), AuditKind::Sync, None, None, &detail);
    }
}

fn job_run_id(job_id: &str, slot: u32) -> String {
    format!("{job_id}.run{slot}")
}

fn snippet_dto(s: Snippet) -> SnippetDto {
    SnippetDto {
        params: s.params(),
        fingerprint: myterm_core::sha256::hex(s.body.as_bytes()),
        id: s.id,
        name: s.name,
        body: s.body,
        folder: s.folder,
        host_ids: s.host_ids,
        on_connect: s.on_connect,
    }
}

fn cert_dto(i: ssh::CertificateInfo) -> CertificateDto {
    CertificateDto { key_id: i.key_id, principals: i.principals, valid_after: i.valid_after, valid_before: i.valid_before }
}

/// Runs the shell inside tmux session `name`, creating it or reattaching;
/// falls back to a plain login shell where tmux isn't installed. Wrapped in
/// `sh -c` so it works whatever the user's login shell is (fish included).
#[frb(ignore)]
pub fn tmux_command(name: &str) -> String {
    let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(40).collect();
    let name = if name.is_empty() { "myterm".to_string() } else { name };
    format!(
        "exec sh -c 'if command -v tmux >/dev/null 2>&1; then exec tmux new-session -A -s {name}; else echo \"tmux is not installed here: running a plain shell (the session will not survive a disconnect).\"; exec \"${{SHELL:-/bin/sh}}\" -l; fi'"
    )
}

/// Sync id and token from the two HKDF outputs of a master key.
fn identity_from(id: &[u8; 32], auth: &[u8; 32]) -> SyncIdentity {
    let token = sha256::hex(auth);
    SyncIdentity {
        vault_id: sha256::hex(&id[..16]),
        auth_hash: sha256::hex(&sha256::digest(token.as_bytes())),
        vault_token: token,
    }
}

/// Windows: protects bytes with DPAPI for the current Windows user (used to
/// keep the vault key for "Unlock with Windows Hello"). Errors elsewhere.
pub fn os_protect(data: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    crate::dpapi::protect(&data)
}

/// Windows: reverses [`os_protect`]. Errors elsewhere.
pub fn os_unprotect(data: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    crate::dpapi::unprotect(&data)
}

#[cfg(test)]
mod tmux_tests {
    use super::tmux_command;

    #[test]
    fn session_name_is_sanitised() {
        let c = tmux_command("myterm-1; rm -rf /");
        assert!(c.contains("new-session -A -s myterm-1rm-rf;"));
        assert!(!c.contains("; rm"));
        assert!(tmux_command("").contains("-s myterm;"));
    }
}
