# MyTerm backlog

Ideas for MyTerm, grouped by area. ✅ = done (version), ⭐ = priority.

## Order (2026-11-29 review)

Working faster and homelab, in stages: 0.6.0 links, scrollback search,
snippet library, health card (done; 0.6.1 fixed opening links, 0.6.2 key
repeat, 0.6.3 sticky ctrl). Scheduled broadcast: 0.7.0 runner, `myterm jobs`,
approval on the runner, broadcast later (done); 0.7.1 phone Jobs screen and
phone approval (done); 0.7.3 expiry warnings and alerts. Then SFTP file browser;
session recording, Proxmox and network-scan import; port forwarding, host key
alerts on every device, confirm before connect, FIDO2 keys, audit export,
Wake-on-LAN, Android widget. Later: Home Assistant actions, TPM keys on
Windows, iOS.

## Staying connected
- ✅ 0.3.0 ⭐ **Auto-reattach.** "Keep session running" hosts run in tmux on
  the server; a dropped connection reconnects by itself and reattaches, and
  the same tab on another device continues the same session.
- ✅ 0.3.0 ⭐ **Jump hosts (ProxyJump).** "Connect via" another host, chains
  included, each hop with its own credentials and host key check.
- **Port forwarding.** Saved local tunnels per host (e.g. Home Assistant or
  Frigate's web UI on localhost), started with the session.
- **Wake-on-LAN** a host before connecting.

## Working faster
- ✅ 0.3.0 ⭐ **Type in several sessions at once (broadcast).**
- ✅ 0.6.0 **Snippet library:** folders, per-host snippets, run-on-connect
  commands (each device approves a new or changed one).
- **SFTP file browser:** browse, upload, download, view logs.
- ✅ 0.6.0 **Search the scrollback,** highlighting errors and IP addresses.
- ✅ 0.6.0 **Clickable links in the terminal** (apps): http and https links
  are highlighted; a tap shows the full address with Open and Copy.
  Still to do: bare hostnames such as `example.com/path`, and OSC 8
  hyperlinks from `myterm` so other terminals make URLs clickable.
- **Session recording** for replay and change records.
- 🚧 0.7.0 **Scheduled broadcast.** (0.7.0: runner, `myterm jobs`, approval
  on the runner, broadcast later; 0.7.1 phone Jobs tab and approval; next 0.7.3 warnings.) Run a command or snippet on chosen hosts or tags
  at a set time or on a repeat (cron-style), without a terminal open: output
  per host, a run history synced to every device, alerts on failure. Jobs run
  on a runner device (`myterm` on an always-on Linux box with hosts and
  certificates scope), never on the sync server, which can't read the vault.
  A new or changed job runs only once approved: on your phone (a Keystore key
  behind a fingerprint, which the runner has pinned) or on the runner itself,
  and approvals expire: one-off jobs after at most 96 hours, repeating jobs
  after at most 365 days, with warnings beforehand and one-tap renewal.
  Every approval and run is audit-logged. Also "broadcast later" in the apps (one-off, at a time, while
  open). Design: docs/scheduled-broadcast.md.

## Security
- ✅ 0.3.0 ⭐ **SSH certificates.** The sync server's CA signs short-lived
  certificates (8 h by default) for each device's own key; a lost device's
  access expires on its own.
- **FIDO2 / YubiKey SSH keys** (`ed25519-sk`, `ecdsa-sk`).
- **TPM-backed SSH keys on Windows.**
- **Host key change alerts on every device** through sync.
- **Audit export** of the hash-chained log to a SIEM or syslog.
- **Per-host "confirm before connect"** for production machines.

## Homelab
- **Inventory import** from `~/.ssh/config`, Proxmox, or a scan of a VLAN.
- ✅ 0.6.0 **Host health card:** uptime, disk, load, pending updates on connect.
- **Home Assistant actions:** run a host's snippet from an HA dashboard or
  automation through the sync server.

## Build and release
- ✅ **No built-in server address.** The apps and `myterm join` ask for the sync
  server's address (`https://myterm.example.com` is only an example) and
  remember the last one entered, also after Stop syncing.

## Platforms
- ✅ 0.4.0 ⭐ **Linux command line (`myterm`).** One Rust binary on the shared crates:
  `myterm ssh` with autocomplete and the password key, `myterm agent` plus a
  generated `~/.ssh/config` so plain ssh/scp/rsync/git use MyTerm's keys,
  certificates and jump hosts, parallel `run` across tagged hosts, per-device
  sync scopes (servers get hosts and certificates, not passwords).
  Still to do from that design: `myterm agent` + `ssh-config --install`
  (plain ssh/scp/git using MyTerm keys), `known-hosts --export`, a `.deb`,
  moving the apps onto the Rust sync client.
- iOS app, if needed. (Linux desktop app and Mosh dropped for now: the
  command line and tmux reattach cover most of their value.)
- Android home-screen widget for favourite hosts; external keyboard and mouse
  on tablets.
- ✅ 0.7.2 Change the master password (also when forgotten, from an unlocked device): Settings → Set a new master password.
