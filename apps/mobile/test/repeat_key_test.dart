import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:myterm/src/widgets/repeat_key.dart';

List<int> esc(String s) => [0x1b, ...s.codeUnits];

void main() {
  test('which keys repeat when held', () {
    for (final k in ['[A', '[B', '[C', '[D', 'OC', '[1;5C', '[H', '[F', '[3~', '[5~', '[6~']) {
      expect(repeatsWhenHeld(esc(k)), isTrue, reason: k);
    }
    expect(repeatsWhenHeld([0x7f]), isTrue);
    for (final k in [
      [0x0d], [0x1b], [0x09], [0x03], [0x04], // Enter, Esc, Tab, Ctrl+C, Ctrl+D
      esc('[2~'), esc('OP'), // Insert, F1
    ]) {
      expect(repeatsWhenHeld(k), isFalse, reason: '$k');
    }
  });

  Future<List<int>> pumpKey(WidgetTester t, {required bool repeat}) async {
    final presses = <int>[];
    await t.pumpWidget(MaterialApp(
      home: Center(
        child: RepeatKey(
          repeat: repeat,
          onPress: () => presses.add(1),
          child: TextButton(onPressed: () => presses.add(1), child: const Text('→')),
        ),
      ),
    ));
    return presses;
  }

  testWidgets('a tap presses once', (t) async {
    final presses = await pumpKey(t, repeat: true);
    await t.tap(find.text('→'));
    await t.pumpAndSettle();
    expect(presses.length, 1);
  });

  testWidgets('holding repeats until released', (t) async {
    final presses = await pumpKey(t, repeat: true);
    final g = await t.startGesture(t.getCenter(find.text('→')));
    await t.pump(const Duration(milliseconds: 600)); // long press starts at 500 ms
    await t.pump(const Duration(milliseconds: 300));
    final held = presses.length;
    expect(held, greaterThan(3));
    await g.up();
    await t.pump(const Duration(milliseconds: 300));
    expect(presses.length, held, reason: 'stops on release, and the release is not an extra tap');
  });

  testWidgets('keys that do not repeat press once when held', (t) async {
    final presses = await pumpKey(t, repeat: false);
    final g = await t.startGesture(t.getCenter(find.text('→')));
    await t.pump(const Duration(seconds: 1));
    await g.up();
    await t.pumpAndSettle();
    expect(presses.length, 1);
  });
}
