import 'dart:convert';

/// Scheduled jobs: schedule strings, the runner's status and run records,
/// as plain Dart (tested in test/jobs_test.dart). The runner (`myterm
/// runner`) parses and runs schedules; the apps only build the kinds they
/// offer and describe them.

/// How a job repeats, as built by the editor.
enum Repeat { once, daily, weekly, monthly }

const weekdays = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

String two(int n) => n.toString().padLeft(2, '0');

/// `once:<UTC time>` for [at] (local), or `cron:CRON_TZ=<tz> <m> <h> …`.
/// [weekday]: 0 = Sunday. [day]: day of month, 1–28.
String buildSchedule(Repeat repeat, {DateTime? at, int hour = 3, int minute = 0, int weekday = 0, int day = 1, String tz = 'UTC'}) {
  switch (repeat) {
    case Repeat.once:
      return 'once:${at!.toUtc().toIso8601String()}';
    case Repeat.daily:
      return 'cron:CRON_TZ=$tz $minute $hour * * *';
    case Repeat.weekly:
      return 'cron:CRON_TZ=$tz $minute $hour * * $weekday';
    case Repeat.monthly:
      return 'cron:CRON_TZ=$tz $minute $hour $day * *';
  }
}

/// The editor's fields for a schedule it can show (null for one it
/// didn't build, which it then keeps as it is).
class ScheduleParts {
  ScheduleParts(this.repeat, {this.at, this.hour = 3, this.minute = 0, this.weekday = 0, this.day = 1, this.tz = 'UTC'});
  final Repeat repeat;
  final DateTime? at;
  final int hour, minute, weekday, day;
  final String tz;
}

ScheduleParts? parseSchedule(String schedule) {
  final s = schedule.trim();
  if (s.startsWith('once:')) {
    final at = DateTime.tryParse(s.substring(5));
    return at == null ? null : ScheduleParts(Repeat.once, at: at.toLocal());
  }
  final m = RegExp(r'^cron:CRON_TZ=(\S+) (\d{1,2}) (\d{1,2}) (\S+) \* (\S+)$').firstMatch(s);
  if (m == null) return null;
  final tz = m[1]!, minute = int.parse(m[2]!), hour = int.parse(m[3]!), dom = m[4]!, dow = m[5]!;
  if (minute > 59 || hour > 23) return null;
  if (dom == '*' && dow == '*') return ScheduleParts(Repeat.daily, hour: hour, minute: minute, tz: tz);
  if (dom == '*' && RegExp(r'^[0-6]$').hasMatch(dow)) {
    return ScheduleParts(Repeat.weekly, hour: hour, minute: minute, weekday: int.parse(dow), tz: tz);
  }
  final d = int.tryParse(dom);
  // (The editor offers days 1–28; later days are kept as set.)
  if (dow == '*' && d != null && d >= 1 && d <= 28) return ScheduleParts(Repeat.monthly, hour: hour, minute: minute, day: d, tz: tz);
  return null;
}

String ordinal(int n) {
  if (n % 100 >= 11 && n % 100 <= 13) return '${n}th';
  return '$n${const {1: 'st', 2: 'nd', 3: 'rd'}[n % 10] ?? 'th'}';
}

String formatLocal(DateTime t) {
  final l = t.toLocal();
  return '${l.year}-${two(l.month)}-${two(l.day)} ${two(l.hour)}:${two(l.minute)}';
}

/// "Every Sunday at 03:15 (Europe/London)", "Once on 2026-12-27 03:00".
String describeSchedule(String schedule) {
  final p = parseSchedule(schedule);
  if (p == null) {
    final s = schedule.trim();
    return s.startsWith('cron:') ? 'Cron ${s.substring(5)}' : s;
  }
  final at = '${two(p.hour)}:${two(p.minute)}';
  switch (p.repeat) {
    case Repeat.once:
      return 'Once on ${formatLocal(p.at!)}';
    case Repeat.daily:
      return 'Every day at $at (${p.tz})';
    case Repeat.weekly:
      return 'Every ${weekdays[p.weekday]} at $at (${p.tz})';
    case Repeat.monthly:
      return 'Monthly on the ${ordinal(p.day)} at $at (${p.tz})';
  }
}

bool isRepeating(String schedule) => !schedule.trim().startsWith('once:');

/// The approval lengths offered: one-off jobs up to 96 hours, repeating
/// jobs up to 365 days (the runner refuses longer).
List<Duration> approvalChoices(bool repeating) => repeating
    ? const [Duration(days: 7), Duration(days: 30), Duration(days: 90), Duration(days: 365)]
    : const [Duration(hours: 1), Duration(hours: 24), Duration(hours: 96)];

String durationLabel(Duration d) => d.inHours <= 96 || d.inHours % 24 != 0 ? '${d.inHours} h' : '${d.inDays} days';

/// What the runner last said about a job (its `job_status` record).
class JobState {
  JobState({required this.state, this.detail = '', this.until, this.by = ''});

  /// approved, needs_approval, approval_expired, cant_run, or unseen.
  final String state;
  final String detail;
  final DateTime? until;
  final String by;

  static JobState parse(String json) {
    if (json.isEmpty) return JobState(state: 'unseen');
    try {
      final v = jsonDecode(json) as Map<String, dynamic>;
      final until = v['until'];
      return JobState(
        state: v['state'] as String? ?? 'unseen',
        detail: v['detail'] as String? ?? '',
        until: until is int && until > 0 ? DateTime.fromMillisecondsSinceEpoch(until * 1000) : null,
        by: v['by'] as String? ?? '',
      );
    } catch (_) {
      return JobState(state: 'unseen');
    }
  }

  bool get approved => state == 'approved';

  /// Approved, but it ends within [within] of [now].
  bool endsSoon(DateTime now, {Duration within = const Duration(days: 7)}) =>
      approved && until != null && until!.difference(now) < within;

  String get label => switch (state) {
        'approved' => 'Approved',
        'needs_approval' => 'Needs approval',
        'approval_expired' => 'Approval expired',
        'cant_run' => "Can't run",
        _ => 'Not seen by its runner yet',
      };
}

class HostResult {
  HostResult(this.host, this.code, this.error, this.output);
  final String host;
  final int? code;
  final String? error;
  final String output;
  bool get ok => error == null && code == 0;
}

/// One run, as the runner recorded it.
class JobRun {
  JobRun({required this.status, required this.started, required this.ended, this.reason = '', this.hosts = const []});

  /// ok, partial, failed, missed, needs_approval, approval_expired, not_run.
  final String status;
  final DateTime started, ended;
  final String reason;
  final List<HostResult> hosts;

  static JobRun? parse(String json) {
    try {
      final v = jsonDecode(json) as Map<String, dynamic>;
      DateTime t(Object? x) => DateTime.fromMillisecondsSinceEpoch(((x as num?) ?? 0).toInt() * 1000);
      return JobRun(
        status: v['status'] as String? ?? '?',
        started: t(v['started']),
        ended: t(v['ended']),
        reason: v['reason'] as String? ?? '',
        hosts: [
          for (final h in (v['hosts'] as List? ?? const []).cast<Map<String, dynamic>>())
            HostResult(h['host'] as String? ?? '?', (h['code'] as num?)?.toInt(), h['error'] as String?, h['output'] as String? ?? ''),
        ],
      );
    } catch (_) {
      return null;
    }
  }

  bool get ok => status == 'ok';

  String get label => switch (status) {
        'ok' => 'OK',
        'partial' => 'Some hosts failed',
        'failed' => 'Failed',
        'missed' => 'Missed (runner off)',
        'needs_approval' => 'Not run: needs approval',
        'approval_expired' => 'Not run: approval expired',
        'not_run' => 'Not run',
        _ => status,
      };
}

/// Newest first.
List<JobRun> parseRuns(Iterable<String> data) {
  final runs = data.map(JobRun.parse).whereType<JobRun>().toList();
  runs.sort((a, b) => b.started.compareTo(a.started));
  return runs;
}

/// Whether an approval payload (from prepareJobApproval) covers exactly the
/// command hash and hosts the person was shown: a sync that lands while the
/// dialog is open must not get something else signed.
bool payloadMatches(String payload, String core, Map<String, String> hosts) {
  try {
    final v = jsonDecode(payload) as Map<String, dynamic>;
    final h = (v['hosts'] as Map<String, dynamic>).map((k, r) => MapEntry(k, r as String));
    return v['core'] == core && h.length == hosts.length && hosts.entries.every((e) => h[e.key] == e.value);
  } catch (_) {
    return false;
  }
}
