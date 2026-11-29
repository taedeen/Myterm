import 'dart:math' as math;
import 'dart:ui' show Color;

import 'package:xterm/xterm.dart';

import 'terminal_text.dart';

/// xterm's buffer as a [CellGrid].
class BufferGrid implements CellGrid {
  BufferGrid(this.buffer);
  final Buffer buffer;

  @override
  int get rowCount => buffer.lines.length;
  @override
  int rowLength(int row) => buffer.lines[row].length;
  @override
  bool isWrapped(int row) => buffer.lines[row].isWrapped;
  @override
  int codePoint(int row, int col) => buffer.lines[row].getCodePoint(col);
  @override
  int cellWidth(int row, int col) => math.max(1, buffer.lines[row].getWidth(col));
}

/// What the search bar looks for.
enum FindMode { text, errors, ips }

List<TextMatch> findIn(LogicalLine line, FindMode mode, String query) => switch (mode) {
      FindMode.text => findText(line, query),
      FindMode.errors => findErrors(line),
      FindMode.ips => findIps(line),
    };

/// A set of highlights that can be replaced in one go. Disposes the anchors
/// too, so they don't pile up on buffer lines.
class Marks {
  Marks(this.controller);
  final TerminalController controller;
  final _items = <TerminalHighlight>[];

  bool get isEmpty => _items.isEmpty;

  void add(Buffer buffer, TextMatch m, Color color) {
    if (m.start.row >= buffer.lines.length || m.last.row >= buffer.lines.length) return;
    final p1 = buffer.createAnchor(m.start.col, m.start.row);
    final p2 = buffer.createAnchor(m.last.col + 1, m.last.row);
    _items.add(controller.highlight(p1: p1, p2: p2, color: color));
  }

  void clear() {
    for (final h in _items) {
      h.p1.dispose();
      h.p2.dispose();
      h.dispose();
    }
    _items.clear();
  }
}
