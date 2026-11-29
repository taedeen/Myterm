import 'package:flutter_test/flutter_test.dart';
import 'package:myterm/src/key_ctrl.dart';

List<int> b(String s) => s.codeUnits;

void main() {
  test('Ctrl with letters and symbols', () {
    expect(withCtrl(b('c')), [3]);
    expect(withCtrl(b('C')), [3], reason: 'the keyboard may capitalise');
    expect(withCtrl(b('x')), [0x18]);
    expect(withCtrl(b('z')), [0x1a]);
    expect(withCtrl(b('[')), [0x1b]);
    expect(withCtrl(b(' ')), [0]);
    expect(withCtrl(b('?')), [0x7f]);
    expect(withCtrl(b('.')), b('.'), reason: 'no Ctrl form: sent as typed');
  });

  test('Ctrl with arrows and page keys', () {
    expect(withCtrl([0x1b, ...b('[D')]), [0x1b, ...b('[1;5D')]);
    expect(withCtrl([0x1b, ...b('OC')]), [0x1b, ...b('[1;5C')]);
    expect(withCtrl([0x1b, ...b('[5~')]), [0x1b, ...b('[5;5~')]);
    expect(withCtrl(b('ls')), b('ls'));
  });

  test('which keys are the Ctrl modifier', () {
    expect(isCtrlKey('ctrl'), isTrue);
    expect(isCtrlKey('Ctrl'), isTrue);
    expect(isCtrlKey('ctrl+B, %'), isFalse);
  });
}
