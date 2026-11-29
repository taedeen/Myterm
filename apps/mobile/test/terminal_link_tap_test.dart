import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:myterm/src/screens/terminal_screen.dart';
import 'package:myterm/src/terminal_style.dart';
import 'package:xterm/xterm.dart';

void main() {
  Future<(Terminal, List<String>)> pane(WidgetTester t) async {
    final terminal = Terminal(maxLines: 1000);
    final opened = <String>[];
    await t.pumpWidget(MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 800,
          height: 400,
          child: TerminalPane(
            terminal: terminal,
            controller: TerminalController(),
            style: terminalStyle(14),
            autofocus: false,
            onLink: opened.add,
          ),
        ),
      ),
    ));
    await t.pump();
    terminal.write('docs at https://example.com/guide and more\r\n');
    await t.pump(const Duration(milliseconds: 400));
    return (terminal, opened);
  }

  Offset cellCenter(WidgetTester t, int col, int row) {
    final state = t.state<TerminalViewState>(find.byType(TerminalView));
    final r = state.renderTerminal;
    final local = r.getOffset(CellOffset(col, row)) + Offset(r.cellSize.width / 2, r.cellSize.height / 2);
    return r.localToGlobal(local);
  }

  testWidgets('tapping a link opens it', (t) async {
    final (_, opened) = await pane(t);
    await t.tapAt(cellCenter(t, 12, 0));
    await t.pump(const Duration(milliseconds: 400));
    expect(opened, ['https://example.com/guide']);
  });

  testWidgets('tapping plain text does nothing', (t) async {
    final (_, opened) = await pane(t);
    await t.tapAt(cellCenter(t, 2, 0));
    await t.pump(const Duration(milliseconds: 400));
    expect(opened, isEmpty);
  });
}
