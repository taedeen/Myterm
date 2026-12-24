import 'package:flutter_test/flutter_test.dart';
import 'package:myterm/src/jobs.dart';

void main() {
  test('builds the schedules the runner reads', () {
    expect(buildSchedule(Repeat.daily, hour: 3, minute: 15, tz: 'Europe/London'), 'cron:CRON_TZ=Europe/London 15 3 * * *');
    expect(buildSchedule(Repeat.weekly, hour: 4, minute: 0, weekday: 0, tz: 'UTC'), 'cron:CRON_TZ=UTC 0 4 * * 0');
    expect(buildSchedule(Repeat.monthly, hour: 23, minute: 59, day: 28, tz: 'UTC'), 'cron:CRON_TZ=UTC 59 23 28 * *');
    final at = DateTime.utc(2026, 12, 27, 3, 0);
    expect(buildSchedule(Repeat.once, at: at), 'once:2026-12-27T03:00:00.000Z');
  });

  test('schedules round-trip through the editor', () {
    for (final s in [
      'cron:CRON_TZ=Europe/London 15 3 * * *',
      'cron:CRON_TZ=UTC 0 4 * * 6',
      'cron:CRON_TZ=Asia/Tokyo 30 12 1 * *',
    ]) {
      final p = parseSchedule(s)!;
      expect(buildSchedule(p.repeat, hour: p.hour, minute: p.minute, weekday: p.weekday, day: p.day, tz: p.tz), s);
    }
    final once = parseSchedule('once:2026-12-27T03:00:00Z')!;
    expect(once.repeat, Repeat.once);
    expect(once.at!.toUtc(), DateTime.utc(2026, 12, 27, 3));
    // Others are kept as they are.
    expect(parseSchedule('cron:CRON_TZ=UTC */5 * * * *'), isNull);
    expect(parseSchedule('cron:CRON_TZ=UTC 0 3 * * 1-5'), isNull);
  });

  test('describes schedules', () {
    expect(describeSchedule('cron:CRON_TZ=Europe/London 15 3 * * 0'), 'Every Sunday at 03:15 (Europe/London)');
    expect(describeSchedule('cron:CRON_TZ=UTC 0 4 * * *'), 'Every day at 04:00 (UTC)');
    expect(describeSchedule('cron:CRON_TZ=UTC 0 4 2 * *'), 'Monthly on the 2nd at 04:00 (UTC)');
    expect(describeSchedule('cron:CRON_TZ=UTC */5 * * * *'), 'Cron CRON_TZ=UTC */5 * * * *');
    expect(ordinal(11), '11th');
    expect(ordinal(23), '23rd');
    expect(isRepeating('once:2026-12-27T03:00:00Z'), isFalse);
    expect(isRepeating('cron:CRON_TZ=UTC 0 4 2 * *'), isTrue);
  });

  test('approval lengths stay within the runner limits', () {
    expect(approvalChoices(false).last, const Duration(hours: 96));
    expect(approvalChoices(true).last, const Duration(days: 365));
    expect(durationLabel(const Duration(hours: 24)), '24 h');
    expect(durationLabel(const Duration(hours: 96)), '96 h');
    expect(durationLabel(const Duration(days: 30)), '30 days');
  });

  test('reads the runner status', () {
    final a = JobState.parse('{"state":"approved","until":1798000000,"by":"Pixel (phone)"}');
    expect(a.approved, isTrue);
    expect(a.by, 'Pixel (phone)');
    expect(a.endsSoon(DateTime.fromMillisecondsSinceEpoch((1798000000 - 3600) * 1000)), isTrue);
    expect(a.endsSoon(DateTime.fromMillisecondsSinceEpoch((1798000000 - 30 * 86400) * 1000)), isFalse);
    final n = JobState.parse('{"state":"needs_approval","detail":"needs approval on the runner"}');
    expect(n.label, 'Needs approval');
    expect(JobState.parse('').state, 'unseen');
    expect(JobState.parse('not json').state, 'unseen');
  });

  test('reads runs, newest first', () {
    final runs = parseRuns([
      '{"v":1,"status":"ok","started":100,"ended":103,"hosts":[{"host":"web1","code":0,"error":null,"output":"hi\\n"}]}',
      '{"v":1,"status":"partial","started":200,"ended":205,"hosts":[{"host":"web1","code":0,"output":""},{"host":"web2","code":null,"error":"timed out after 120s","output":""}]}',
      'garbage',
    ]);
    expect(runs.length, 2);
    expect(runs.first.status, 'partial');
    expect(runs.first.hosts[1].ok, isFalse);
    expect(runs.last.hosts.single.output, 'hi\n');
    expect(runs.last.label, 'OK');
  });

  test('approvals sign only what was shown', () {
    const p = '{"job":"j","core":"c1","hosts":{"a":"ops@10.0.0.1:22"},"approved_at":1,"expires_at":2}';
    expect(payloadMatches(p, 'c1', {'a': 'ops@10.0.0.1:22'}), isTrue);
    expect(payloadMatches(p, 'c2', {'a': 'ops@10.0.0.1:22'}), isFalse);
    expect(payloadMatches(p, 'c1', {'a': 'ops@10.0.0.9:22'}), isFalse);
    expect(payloadMatches(p, 'c1', {'a': 'ops@10.0.0.1:22', 'b': 'x'}), isFalse);
    expect(payloadMatches('nope', 'c1', {}), isFalse);
    expect(parseSchedule('cron:CRON_TZ=UTC 0 3 31 * *'), isNull);
  });
}
