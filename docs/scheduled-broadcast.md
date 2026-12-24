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
schedule `rm -rf` on every server. Sync alone must never be enough to make a
runner run something new. A job runs only with an approval the runner can
check for itself.

**Approvers.** An approver is a device the runner has been told to trust,
normally your phone.

- Each approver has an **approval key**, an ECDSA P-256 key made in Android's
  Keystore (StrongBox where the phone has it), which never leaves the phone and
  signs only after a fingerprint or face check. This uses the same Keystore
  code as the hardware SSH keys. On Windows, a TPM key once TPM keys land; until
  then Windows can't approve.
- The runner pins approver public keys locally, never from sync: on the runner,
  `myterm runner trust <device>` shows the key's fingerprint, which you compare
  with the one under Settings → This device → Approval key on the phone. A
  compromised device can't add itself as an approver through sync.
- Revoking a device in MyTerm also takes away its approvals: the runner checks
  the synced device list, which can only remove trust, never add it.

**Approving.** A new or changed job shows on the phone as **Needs approval**
with the command, every target host, the schedule and the runner. **Approve**
asks for a fingerprint, then signs:

```
"myterm-job-approval-v1" || runner device id || job id || job fingerprint
    || approved at || expires at
```

and syncs a `job_approval` record (job id, fingerprint, approver device id,
approved at, expires at, signature). The runner runs a job only if it holds a valid signature for
that exact fingerprint, from a pinned and not revoked approver. Because the
signature covers the runner and the fingerprint, it can't be moved to another
job, another runner or an edited version of the same job.

- `myterm jobs approve <job>` on the runner itself also works (it's local, so it
  needs no signature), for when no phone is at hand.
- Removing a host from the job, or disabling it, needs no approval. Anything
  that widens it (a host or tag added, the command, schedule or runner changed)
  changes the fingerprint and needs a new one.
- **Approvals expire.** The phone signs the expiry time with the rest, and the
  runner checks it against the job's schedule, which is part of the signed
  fingerprint, so it can't be stretched by editing either:

  | Job | Longest approval | Choices when approving |
  | --- | --- | --- |
  | One-off (`once:`) | 96 hours | 1 h, 24 h, 96 h |
  | Repeating (cron) | 365 days | 7 days, 30 days, 90 days, 365 days |

  The runner refuses an approval whose expiry is past the longest for its kind,
  or has passed by the runner's own clock. A repeating job keeps its original
  approval for its whole life, up to 365 days, as long as it isn't changed.
- **Warnings before expiry**, on the Jobs screen, as a phone notification and
  in the runner's alert webhook:

  | Job | Warned |
  | --- | --- |
  | Repeating | 30 days, 7 days and 1 day before, and at the last run before expiry ("this is the last run before its approval ends") |
  | One-off | 12 hours before, if it's due after the approval ends |

  Each warning names the job, the runner and the expiry date. **Renew** (with a
  fingerprint) signs a fresh approval for the same fingerprint; one tap can
  renew every unchanged job of a runner whose approval ends within 30 days.
- **When it lapses**, the job stays, marked **Approval expired**; runs are
  recorded as **Not run: approval expired**, and the failure alert says so.
- Approvals made on the runner with `myterm jobs approve` expire the same way.
- Each approval is written to the approver's and the runner's audit logs.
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
- "Run now" on a phone asks the runner over sync. It runs only a fingerprint that
  already has a valid approval.

## Steps

1. **Broadcast later** in the apps (small, no sync change).
2. Core: `Job`/`JobRun` types, fingerprint, schedule parser and next-run
   calculation, with tests (time zones, daylight saving, missed runs).
3. FFI: job, run and approval records, signature check, `AuditKind::JobRun`
   and `AuditKind::JobApproved`.
4. CLI: `myterm jobs …`, `myterm runner` (systemd unit, `--tags`) and
   `myterm runner trust`, reusing `run::run`.
5. Apps: Jobs screen (create, edit, history, output); approval keys in Android
   Keystore behind a biometric check; Approve; run now.
6. Alerts by webhook; user guide section; screenshots.

## Open questions

- Should a snippet-based job follow snippet edits (re-approval on each change)
  or copy the command at approval time? Proposed: follow, so the fingerprint
  includes the snippet's body.
- Decided: approvals expire after at most 96 hours for one-off jobs and 365
  days for repeating jobs, with warnings before expiry.
