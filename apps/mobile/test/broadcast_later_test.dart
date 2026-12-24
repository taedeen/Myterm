import 'package:flutter_test/flutter_test.dart';
import 'package:myterm/src/broadcast_later.dart';

class Fake {
  Fake(this.name);
  final String name;
  bool live = true;
  final sent = <String>[];
}

void main() {
  late DateTime clock;
  late Fake a, b;
  late BroadcastLater<Fake> later;

  setUp(() {
    clock = DateTime(2026, 12, 24, 14, 0, 0);
    a = Fake('web1');
    b = Fake('web2');
    later = BroadcastLater<Fake>(
      isLive: (s) => s.live,
      sendTo: (s, cmd) => s.sent.add(cmd),
      describe: (s) => s.name,
      clock: () => clock,
      useTimer: false,
    );
  });

  test('sends once, at the time, to every session', () {
    later.schedule('sudo apt upgrade -y', DateTime(2026, 12, 24, 14, 5), [a, b]);
    expect(later.remaining, const Duration(minutes: 5));
    clock = DateTime(2026, 12, 24, 14, 4, 59);
    later.tick();
    expect(a.sent, isEmpty);
    expect(countdown(later.remaining!), '0:01');
    clock = DateTime(2026, 12, 24, 14, 5, 1);
    later.tick();
    later.tick();
    expect(a.sent, ['sudo apt upgrade -y']);
    expect(b.sent, ['sudo apt upgrade -y']);
    expect(later.pending, isNull);
    expect(later.result, contains('2 sessions'));
  });

  test('more than 30 seconds late: cancelled, nothing sent', () {
    later.schedule('reboot', DateTime(2026, 12, 24, 14, 1), [a, b]);
    clock = DateTime(2026, 12, 24, 14, 1, 31); // the phone slept through it
    later.tick();
    expect(a.sent, isEmpty);
    expect(b.sent, isEmpty);
    expect(later.result, contains("couldn't be sent on time"));
  });

  test('a session that drops cancels it for all', () {
    later.schedule('uptime', DateTime(2026, 12, 24, 14, 1), [a, b]);
    b.live = false;
    clock = DateTime(2026, 12, 24, 14, 0, 30);
    later.tick();
    clock = DateTime(2026, 12, 24, 14, 1);
    b.live = true;
    later.tick();
    expect(a.sent, isEmpty);
    expect(later.result, 'Cancelled: web2 disconnected');
  });

  test('changing the group cancels it; the same group does not', () {
    later.schedule('uptime', DateTime(2026, 12, 24, 14, 1), [a, b]);
    later.groupChanged([b, a]);
    expect(later.pending, isNotNull);
    later.groupChanged([a]);
    expect(later.pending, isNull);
    expect(later.result, contains('group changed'));
  });

  test('bad requests are refused', () {
    final soon = DateTime(2026, 12, 24, 14, 1);
    expect(() => later.schedule('  ', soon, [a]), throwsArgumentError);
    expect(() => later.schedule('ls\nrm -rf x', soon, [a]), throwsArgumentError);
    expect(() => later.schedule('ls', soon, []), throwsArgumentError);
    expect(() => later.schedule('ls', DateTime(2026, 12, 24, 13, 59), [a]), throwsArgumentError);
    expect(() => later.schedule('ls', DateTime(2026, 12, 25, 14, 1), [a]), throwsArgumentError);
    expect(later.pending, isNull);
  });

  test('cancel by hand', () {
    later.schedule('ls', DateTime(2026, 12, 24, 14, 1), [a]);
    later.cancel();
    clock = DateTime(2026, 12, 24, 14, 1);
    later.tick();
    expect(a.sent, isEmpty);
    expect(later.result, 'Cancelled');
  });

  test('times of day roll to tomorrow once passed', () {
    final now = DateTime(2026, 12, 24, 14, 0);
    expect(nextAt(now, 15, 30), DateTime(2026, 12, 24, 15, 30));
    expect(nextAt(now, 14, 0), DateTime(2026, 12, 25, 14, 0));
    expect(nextAt(now, 9, 0), DateTime(2026, 12, 25, 9, 0));
    expect(countdown(const Duration(hours: 1, minutes: 2, seconds: 3)), '1:02:03');
  });
}
