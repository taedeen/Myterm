# Changelog

## 0.7.3

Server tools only; the apps, `myterm` and the sync server work as in 0.7.2.
Get it on a server with `upgrade.sh --self-update`.

- **`upgrade.sh` no longer rebuilds an app when nothing in it changed.** New
  commits that only touch CI files, docs, `*.md` or `LICENSE` are fetched
  without a backup, rebuild or restart. An app in a subfolder, such as the sync
  server, is rebuilt only when that folder changes. Set `ignore` in
  `apps.conf` to choose the paths; `--force` still rebuilds. `--list` says
  when none of the new changes are in the app.
- **Fixed in the guide:** after changing the sync server's `.env`, apply it
  with `upgrade.sh myterm-sync --force`. Without `--force` nothing happened
  when the server was already up to date.

## 0.7.2

- **Set a new master password, also if you've forgotten it.** Settings → Set a
  new master password, on a device where the vault is unlocked (fingerprint,
  face or Windows Hello). After a biometric check your vault gets a new key
  under the new password; the sync server moves to it and your other devices
  join again with the new password (on Linux: `myterm join`). The old
  password stops working everywhere.

## 0.7.1

Scheduled jobs on the phone. **Before you use it, upgrade `myterm` on your
runner to 0.7.1 and restart it** (a 0.7.0 runner ignores phone approvals),
then run `myterm runner trust` there once your phone has an approval key.
Jobs approved on a 0.7.0 runner need approving once more after the upgrade.

- **Jobs tab** in the apps: every job with its schedule, runner, next run
  and approval state; a badge counts jobs that need approving or renewing
  within a week. Each job shows its command, every host with the address and
  jump path it's reached by, and its last 20 runs with each host's output.
  Enable, disable, run now, edit and delete from there.
- **Create and edit jobs** on the phone or Windows: a command or snippet, on
  hosts and tags, once (a date and time) or daily, weekly or monthly at a
  time, in a time zone (the phone's own by default), on a runner you pick.
- **Approve on the phone** (Android): a fingerprint check signs the approval
  with the phone's approval key, kept in StrongBox or the TEE and used for
  nothing else. Choose how long it lasts: 1, 24 or 96 hours for a one-off
  job, 7, 30, 90 or 365 days for a repeating one. **Renew** and **Withdraw
  approval** too; withdrawing also stops a job approved on the runner.
- **The runner checks every phone approval itself:** the signature by a key
  it was told to trust (`myterm runner trust`, comparing fingerprints with
  Jobs → key on the phone; never trusted through sync), for exactly that
  command, schedule, runner and hosts, from a device still in the vault,
  dated by a sane clock and within the 96-hour or 365-day limit.
  `myterm runner revoke` now sticks even while a signed approval is synced.
- The runner tells the apps each job's state (approved until when and by
  whom, or why it can't run), and `myterm jobs list` and `show` print it.
- New: `myterm jobs withdraw`, `myterm runner trust` and `untrust`.

## 0.7.0

Scheduled jobs, part one. **Not in this release:** the phone can't create,
approve or view jobs yet (that's 0.7.1), and expiry warnings and alerts
before an approval runs out come in 0.7.2. In 0.7.0 jobs are created with
`myterm jobs` and approved on the runner itself.

- **Scheduled jobs on a runner.** `myterm jobs add` runs a command or a
  snippet on hosts or tags once (`--at`) or on a repeat (`--cron`, with a
  time zone; clock changes handled). Jobs run on a *runner*: an always-on
  Linux machine set up with `myterm runner join` and `myterm runner start`
  (or as a systemd service, `myterm runner unit`). It's a device of its own
  with certificates only, never the sync server.
- **Nothing runs until approved on the runner.** `myterm runner approve`
  shows exactly what will run, on which hosts (each by user, address and
  jump path) and until when. One-off jobs can be approved for up to 96 hours,
  repeating jobs for up to 365 days. A changed command, schedule or host
  address needs approving again. Approvals and runs go in the audit log.
- **Run history on every device.** `myterm jobs list`, `show` and `runs`
  show each run's status and each host's output (the last 20 runs per job).
  A run more than an hour late (runner off) is recorded as missed, not run
  late; a killed runner never repeats a run.
- **Alerts** on failure (or always) to an ntfy topic or a Home Assistant
  webhook: `myterm runner webhook URL`. Output never leaves the vault.
- **Broadcast later** in the apps: in the Broadcast sheet, **Send at…** types
  one command into the ticked sessions in 1 minute to 24 hours, with a
  countdown and Cancel. It's cancelled, not sent, if a session disconnects,
  the group changes, or it can't be sent within 30 seconds of the time.
- `myterm run` and jobs run commands without a terminal (no PTY, input
  closed), so a command that prompts fails instead of hanging.

## 0.6.3

- Phone key bar: **ctrl** now waits for the next key. Tap it (it lights up),
  then press C on the keyboard for Ctrl+C, X for Ctrl+X, and so on; it
  also works with the bar's own keys (ctrl then ← jumps a word). Tap it
  again to cancel. Before, it always sent Ctrl+C.

## 0.6.2

- Phone key bar: holding an arrow key keeps it moving, like a hardware
  keyboard (after half a second, about 16 presses a second). Backspace,
  Delete, Home, End, Page Up and Page Down repeat too; Enter, Esc, Tab and
  Ctrl keys never do.

## 0.6.1

- Tapping or clicking a highlighted link now opens it (0.6.0 highlighted
  links but taps never reached them).

## 0.6.0

- **Links in the terminal.** http and https links are highlighted; tap one
  (or click it on Windows) to see the full address, then open or copy it.
  Other kinds of link are never opened.
- **Find in scrollback.** The search button (Ctrl+Shift+F on a keyboard)
  searches the whole scrollback and highlights every match; the arrows step
  through them. Two quick filters find error lines (failed, refused, denied,
  ...) and IP addresses.
- **Snippet library.** Snippets have folders, can belong to chosen hosts
  (they are only suggested there), and can run when a new tab to those hosts
  connects. Each device shows a run-on-connect snippet and asks before
  running it the first time and again whenever its text changes; runs are
  recorded in the audit log, never typed into other sessions, and don't
  repeat on reconnects or on "Keep session running" hosts. Snippets can now
  be deleted.
- **Host health card.** Turn on "Health card" for a host to see uptime, load,
  disk space and waiting package updates when you connect. The check runs
  read-only commands on a separate channel, so nothing is typed into your
  shell or its history.
- Android: copied text now shows up in the keyboard's clipboard history
  (Gboard). Copies go through Android's clipboard directly, labelled MyTerm.

## 0.5.2

- Selecting text: drag past the top or bottom of the terminal and it scrolls,
  extending the selection beyond one screen (phone long-press and Windows
  mouse drag).

## 0.5.1

**Security update.** The SSH library (russh) is updated from 0.54 to 0.65.2,
fixing the russh advisories GitHub reported. The ones that affect MyTerm, as
an SSH client, all need a malicious or compromised server or jump host, and
could crash a session or use up memory; none exposes passwords or keys:

- channel messages for channels the client never opened were accepted, so a
  server could forge a command's exit status (GHSA-47hw-gvq5-r2gm);
- oversized fields, decompressed packets and EXT_INFO messages could exhaust
  memory;
- malformed key-exchange replies could crash the session.

Host certificates offered by a server are checked by the key they certify,
as before. Hardware-key sign-in is unchanged for users.

## 0.5.0

**Ready for a public repository, with a user guide.**

- **Server tools work with a public repository:** `bootstrap.sh` and
  `upgrade.sh` fetch over HTTPS without a deploy key, release downloads need no
  token, and `deploy-apk.sh` without a token installs public release APKs.
  Private repositories work as before.
- `upgrade.sh` says why GitHub refused a download (token rejected, no access,
  private repository without a token) instead of "token, network?".
- Windows: settings saved in quick succession no longer fail with "file in use".
- **No built-in sync server address:** the apps and `myterm join` ask for
  yours (`https://myterm.example.com` is shown as an example) and remember the
  last one entered, also after Stop syncing. `myterm join` takes the address
  as an optional argument.
- The apps' hints, docs and tests use example names and addresses only.
- User guide in `docs/user-guide.md`, with screenshots from the Screenshots
  workflow.

## 0.4.0

**MyTerm on the Linux command line (`myterm`)**, for x86_64 and aarch64
(Raspberry Pi). Another device on your vault, through the same sync server:

- `myterm join`: joins your vault with the master password and a **sync
  scope**: `full`, `certs` (hosts, history and an SSH certificate, no stored
  passwords or keys; the default, for servers) or `hosts`. `--create` starts a
  new vault from Linux.
- `myterm`: host picker. `myterm ssh server1`: MyTerm's client in your terminal,
  with jump hosts, certificates, saved credentials, and a status line showing
  autocomplete suggestions from your shared history (Ctrl+] then 1-6 runs one,
  p types the stored password, . disconnects). `--tmux` reattaches to the same
  server-side session as the app's first tab.
- `myterm ssh server1 -- cmd`, `myterm run 'cmd' -t homelab` (parallel, output per
  host), `myterm multi` (tmux panes with typing sent to all).
- `myterm import ~/.ssh/config`, `myterm set` (host options), `myterm cert
  [--renew|--trust]` (`--trust` makes this machine's sshd accept MyTerm
  certificates), `sync`, `status`, `devices`, `rename`, `audit`, completions.
- Unlocking keeps the key in a small background process for 15 minutes of
  inactivity (locked in memory, your user only); `myterm lock` ends it.
- Installed and updated by `upgrade.sh --setup myterm-cli` (release download,
  checksum checked) or from the release's tar.gz.

## 0.3.0

- **Keep session running (auto-reattach):** a per-host option that runs the
  shell in tmux on the server. If the connection drops (Wi-Fi to mobile data,
  sleep, server restart) MyTerm reconnects by itself and you're back where
  you were. The same tab on another device opens the same session. Falls back
  to a plain shell where tmux isn't installed.
- **Jump hosts:** "Connect via" another host. Jump hosts may themselves go
  through others; each hop uses its own saved credentials and host key check.
- **Broadcast:** type in several sessions at once (the tower button). Typing,
  key bar, paste, snippets and suggestions go to every ticked session; stored
  passwords never do.
- **SSH certificates:** the sync server can sign short-lived certificates for
  each device's own key (Settings → SSH certificate). See server/README.md.
- Backlog of further ideas in BACKLOG.md.

## 0.2.0

The first release of the whole suite: Android app, Windows app, sync server
and server tools.

**Windows app (new)**
- Installer: per-user (no admin prompt), Start menu entry, optional desktop
  shortcut, upgrades in place, clean uninstall. A portable zip is included too.
- Signed by "MyTerm" (installer, app, uninstaller and DLLs, with timestamps).
  Run `Trust-MyTerm.ps1` once per PC to trust the certificate.
- Windows Hello unlock (vault key kept with DPAPI).
- Mouse: select to copy, right-click to paste. Ctrl + = / - / 0 for text size.

**Both apps**
- Split view: two sessions side by side or top and bottom.
- Session tabs, copy and paste, compact bars, text size setting.
- Autocomplete: one tap (or Tab, then Enter) runs a suggestion; combined
  `cd a/b` suggestions; history shared across hosts and kept across restarts.
- Key bar defaults to Basic and remembers your choice.
- Passwords on hosts, port defaults to 22, trusted host keys remembered.
- Audit log kept across restarts; records syncs and errors.

**Sync**
- Self-hosted sync server (Docker), end-to-end encrypted.
- Devices list: see what syncs, rename this device, forget retired devices.
- Revoke a lost or stolen device: the vault gets a new key (optionally a new
  master password), the server moves to it, and other devices follow with
  the master password.
- Changes are sent before the app locks; sync on unlock and on return to the
  app; recovers when the server's database is reset; shows each device's
  vault id so mismatched vaults are easy to spot.

**Server tools**
- `upgrade.sh` for any app in your GitHub repositories (Docker or not),
  `--self-update`; `bootstrap.sh` sets up a new server.
- `deploy-apk.sh` installs the newest APK from any repository and remembers
  every device (IP, connection and pairing ports).
