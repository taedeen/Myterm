/// Finding things in terminal text: links, search matches, errors and IP
/// addresses. Pure Dart (no Flutter, no xterm) so it can be unit tested; the
/// terminal screen adapts xterm's buffer to [CellGrid].
library;

/// Rows of terminal cells, as the screen holds them.
abstract class CellGrid {
  int get rowCount;
  int rowLength(int row);

  /// True if [row] continues the row above (the text wrapped, no newline).
  bool isWrapped(int row);

  /// The character in a cell; 0 for an empty cell.
  int codePoint(int row, int col);

  /// Cells the character takes: 2 for wide (CJK, most emoji), else 1.
  int cellWidth(int row, int col);
}

class Cell {
  const Cell(this.row, this.col);
  final int row;
  final int col;
  @override
  bool operator ==(Object other) => other is Cell && other.row == row && other.col == col;
  @override
  int get hashCode => Object.hash(row, col);
  @override
  String toString() => '($row,$col)';
}

/// One line as the program printed it: rows joined across wraps, with the
/// cell each character came from.
class LogicalLine {
  LogicalLine(this.text, this.cells);
  final String text;
  final List<Cell> cells;

  int get firstRow => cells.isEmpty ? -1 : cells.first.row;
}

/// A match: from [start] up to and including [last].
class TextMatch {
  const TextMatch(this.start, this.last, this.text);
  final Cell start;
  final Cell last;
  final String text;

  bool covers(Cell c) {
    bool after(Cell a, Cell b) => a.row > b.row || (a.row == b.row && a.col >= b.col);
    return after(c, start) && after(last, c);
  }

  @override
  String toString() => 'TextMatch($start..$last "$text")';
}

/// The logical lines touching rows [from]..[to] (inclusive), extended to the
/// start and end of any line wrapped across those bounds.
List<LogicalLine> logicalLines(CellGrid g, {int from = 0, int? to}) {
  final last = (to ?? g.rowCount - 1).clamp(-1, g.rowCount - 1);
  var row = from.clamp(0, g.rowCount);
  while (row > 0 && row <= last && g.isWrapped(row)) {
    row--;
  }
  final out = <LogicalLine>[];
  while (row <= last) {
    final text = StringBuffer();
    final cells = <Cell>[];
    var r = row;
    do {
      final n = g.rowLength(r);
      var skip = 0;
      for (var c = 0; c < n; c++) {
        if (skip > 0) {
          skip--; // the rest of a wide character
          continue;
        }
        final cp = g.codePoint(r, c);
        if (cp == 0) {
          text.write(' '); // empty cell: keeps words apart
        } else {
          text.writeCharCode(cp);
          skip = g.cellWidth(r, c) - 1;
        }
        // One cell per UTF-16 unit (a character above U+FFFF takes two).
        cells.add(Cell(r, c));
        if (cp > 0xFFFF) cells.add(Cell(r, c));
      }
      r++;
    } while (r < g.rowCount && g.isWrapped(r));
    final trimmed = text.toString().trimRight();
    out.add(LogicalLine(trimmed, cells.sublist(0, trimmed.length)));
    row = r;
  }
  return out;
}

// ------------------------------------------------------------ matchers

final _url = RegExp(r'''https?://[^\s<>"'`{}|\\^]+''', caseSensitive: false);

/// http and https links in [line]. Trailing punctuation that usually ends a
/// sentence is left out, and a closing bracket only stays if it closes one
/// opened inside the link (as in Wikipedia links).
List<TextMatch> findLinks(LogicalLine line) {
  final out = <TextMatch>[];
  for (final m in _url.allMatches(line.text)) {
    var end = m.end;
    String s() => line.text.substring(m.start, end);
    while (end > m.start) {
      final ch = line.text[end - 1];
      if ('.,;:!?\'"'.contains(ch)) {
        end--;
        continue;
      }
      final pair = {')': '(', ']': '[', '}': '{'}[ch];
      if (pair != null && pair.allMatches(s()).length < ch.allMatches(s()).length) {
        end--;
        continue;
      }
      break;
    }
    final text = s();
    final uri = Uri.tryParse(text);
    if (uri == null || uri.host.isEmpty) continue;
    out.add(TextMatch(line.cells[m.start], line.cells[end - 1], text));
  }
  return out;
}

/// The link at [cell], if any.
String? linkAt(CellGrid g, Cell cell) {
  for (final line in logicalLines(g, from: cell.row, to: cell.row)) {
    for (final m in findLinks(line)) {
      if (m.covers(cell)) return m.text;
    }
  }
  return null;
}

/// Plain-text matches of [query], ignoring case.
List<TextMatch> findText(LogicalLine line, String query) {
  if (query.isEmpty) return const [];
  final hay = line.text.toLowerCase();
  final needle = query.toLowerCase();
  final out = <TextMatch>[];
  var i = hay.indexOf(needle);
  while (i >= 0) {
    final end = i + needle.length;
    if (end <= line.cells.length) {
      out.add(TextMatch(line.cells[i], line.cells[end - 1], line.text.substring(i, end)));
    }
    i = hay.indexOf(needle, end);
  }
  return out;
}

final _error = RegExp(
  r"\b(errors?|err|failed|failure|fail|fatal|panic(?:ked)?|exception|traceback|denied|refused|unreachable|"
  r"cannot|can't|unable|timed? ?out|segmentation fault|critical|not found)\b",
  caseSensitive: false,
);

/// Words that usually mean something went wrong.
List<TextMatch> findErrors(LogicalLine line) => _matches(line, _error);

final _ipv4 = RegExp(
  r'(?<![\w.])(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}(?:/(?:3[0-2]|[12]?\d))?(?::\d{1,5})?(?![\w.])',
);
final _ipv6 = RegExp(r'(?<![\w:])(?:[0-9a-fA-F]{0,4}:){2,7}[0-9a-fA-F]{0,4}(?:/\d{1,3})?(?![\w:])');

/// IPv4 and IPv6 addresses (with an optional /prefix, and :port for IPv4).
List<TextMatch> findIps(LogicalLine line) {
  final out = _matches(line, _ipv4);
  for (final m in _ipv6.allMatches(line.text)) {
    final addr = m[0]!.split('/').first;
    if (!_looksLikeIpv6(addr)) continue;
    out.add(TextMatch(line.cells[m.start], line.cells[m.end - 1], m[0]!));
  }
  out.sort((a, b) => a.start.row != b.start.row ? a.start.row - b.start.row : a.start.col - b.start.col);
  return out;
}

/// Tells addresses from times (10:01:02) and MAC addresses.
bool _looksLikeIpv6(String s) {
  final compressed = s.contains('::');
  if (compressed && s.indexOf('::') != s.lastIndexOf('::')) return false;
  if (s.contains(':::')) return false;
  final groups = s.split(':').where((g) => g.isNotEmpty).toList();
  if (compressed) return groups.length <= 7 && (s.length > 2 || s == '::') && s != '::';
  return groups.length == 8;
}

List<TextMatch> _matches(LogicalLine line, RegExp re) => [
      for (final m in re.allMatches(line.text))
        if (m.end > m.start) TextMatch(line.cells[m.start], line.cells[m.end - 1], m[0]!),
    ];

/// True for links the terminal opens: http and https only, with a host.
bool isOpenableLink(String url) {
  final uri = Uri.tryParse(url);
  return uri != null && (uri.isScheme('http') || uri.isScheme('https')) && uri.host.isNotEmpty;
}
