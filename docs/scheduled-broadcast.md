# Scheduled broadcast: design

Status: proposed (backlog, "Working faster").

## What broadcast does today

Broadcast mirrors keystrokes: while two or more tabs are in the broadcast set,
what you type in one is typed into the others (`TerminalSession.send` with
`mirror: true`). It needs the app open, every session connected, and you
watching. Nothing records what ran or what came back.

`myterm run` (Linux) is the non-interactive cousin: one command on many hosts
or tags, in parallel, on its own SSH connection per host, with the exit status
and output grouped per host.

Scheduling extends the second, not the first. Replaying keystrokes into live
shells at a set time is fragile: the shell may be in an editor, a pager or a
password prompt, and nobody is there to see. A scheduled job runs a command on
its own exec channel, captures the exit status and output, and reports them.

## Two features

1. **Broadcast later** (apps, small). In the broadcast sheet, "Send at…" queues
   one line for the current broadcast set at a time in the next 24 hours, with
   a countdown banner and Cancel. It runs only while the app is open and the
   sessions are connected; otherwise it's cancelled and says so. No sync.
2. **Scheduled jobs** (new). A job is a command or snippet, a target (hosts
   and/or tags) and a schedule. It runs on a runner device, without a terminal.

The rest of this document is about scheduled jobs.

## Where jobs run

| Option | Verdict |
| --- | --- |
| The apps (Android, Windows) | No. Android stops background work, and a laptop sleeps. |
| The sync server | No. It holds only encrypted blobs and has no keys, by design. Giving it keys would make it a single place to steal access to every host. |
| A runner device | Yes. `myterm` on an always-on Linux machine, running `myterm runner` as a systemd service. |

A runner is an ordinary enrolled device with sync scope **hosts and
certificates** (no stored passwords or keys). It signs in with its own key and
MyTerm SSH certificates, which expire after 8 hours, so revoking the runner, or
the sync server refusing it a certificate, stops every job at once.

Hosts that only have a password, or that need a hardware key, can't be run on
a schedule. The job editor says so per host.

## Data (all synced, end-to-end encrypted, per-field records)

`job` records (new kind `K_JOB`):

- `name`, `command` (or `snippet_id`), `targets` (host ids), `tags`
- `schedule`: `once:<ISO time>`, or a cron expression with a time zone
  (`cron:CRON_TZ=Europe/London 15 3 * * 0`)
- `runner` (device id), `parallel` (default 4), `timeout` (default 120 s)
- `enabled`, `notify` (`never`, `failures`, `always`)
- `fingerprint`: SHA-256 of command + targets + tags + schedule + runner, so an
  edit to any of them is a new job as far as approval goes

`job_run` records, written by the runner: job id, the fingerprint that ran,
start and end time, then per host the exit status, error and the last 16 KB of
output. Runs older than a set age (default 30 days) are deleted.

Old clients ignore both kinds, as with every new field so far.

## Approval: a synced job must not run unasked

Jobs sync to every device, so a compromised or careless device could otherwise
schedule `rm -rf` on every server. The same rule as run-on-connect snippets
applies, but on the runner:

- The runner keeps a local list of approved fingerprints, which isn't synced.
- A new or changed job waits as **Needs approval** until someone runs, on the
  runner, `myterm jobs approve <job>`. That shows the command, the hosts and the
  schedule. Or they approve it from a device that holds the runner's approval
  key (a later step, not in the first version).
- The apps show the waiting state and the command to run.
- Removing a host from the job, or disabling it, needs no approval. Anything
  that widens it (a host added, the command changed) does.
- Hosts marked **Confirm before connect** (backlog) are never run on a schedule.

## Running

- `myterm runner` loads jobs at each sync and computes the next run time in the
  job's time zone (daylight saving handled by the cron library).
- At the time: it gets certificates as `myterm run` does, then runs on each
  target with the existing `run::run` (parallel, timeout), on an exec channel
  with no tty.
- A run that was missed (the runner was off) runs once when the runner comes
  back if it's less than an hour late, otherwise it's recorded as **Missed**.
- One job never overlaps itself: a run still going when the next is due skips
  the next, recording **Skipped (still running)**.
- Each run writes a `job_run` record and an audit entry (`AuditKind::JobRun`,
  with the job, fingerprint and hosts) in the runner's tamper-evident log.

## Results and alerts

- Apps: a **Jobs** screen lists jobs with their next run, last result (green,
  amber for some hosts failed, red) and history. Tapping a run shows each
  host's output.
- `myterm jobs list | show <job> | runs <job> | approve | disable | run-now`.
- Failure alerts: the runner posts to a webhook URL set on the runner
  (ntfy, Home Assistant, Slack and the like), with the job name and failed
  hosts only, never the output.

## Safety rails

- Commands run as the host's user. MyTerm never adds sudo, and there's no tty,
  so a command that asks for a password fails instead of waiting.
- A per-job maximum number of hosts (default 20). Above that the job needs
  `--allow-wide`.
- A runner can be limited to tags (`myterm runner --tags lab`) so a job can't
  reach hosts outside them, even if approved.
- "Run now" on a phone asks the runner over sync. It runs only an already
  approved fingerprint.

## Steps

1. **Broadcast later** in the apps (small, no sync change).
2. Core: `Job`/`JobRun` types, fingerprint, schedule parser and next-run
   calculation, with tests (time zones, daylight saving, missed runs).
3. FFI: job and run records, approval state, `AuditKind::JobRun`.
4. CLI: `myterm jobs …` and `myterm runner` (systemd unit, `--tags`),
   reusing `run::run`.
5. Apps: Jobs screen (create, edit, history, output), the "needs approval"
   state, run now.
6. Alerts by webhook; user guide section; screenshots.

## Open questions

- Should a snippet-based job follow snippet edits (re-approval on each change)
  or copy the command at approval time? Proposed: follow, so the fingerprint
  includes the snippet's body.
- Approval from a phone, signed with a key held only by chosen devices, so a
  headless runner can be approved without SSH. Proposed for a later version.
