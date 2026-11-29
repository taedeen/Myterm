import 'package:flutter_test/flutter_test.dart';
import 'package:myterm/src/terminal_text.dart';

/// Rows of fixed width; rows listed in [wrapped] continue the row above.
class FakeGrid implements CellGrid {
  FakeGrid(List<String> rows, {this.width = 20, this.wrapped = const {}})
      : rows = [for (final r in rows) r.runes.toList()];
  final List<List<int>> rows;
  final int width;
  final Set<int> wrapped;

  @override
  int get rowCount => rows.length;
  @override
  int rowLength(int row) => width;
  @override
  bool isWrapped(int row) => wrapped.contains(row);
  @override
  int codePoint(int row, int col) => col < rows[row].length ? rows[row][col] : 0;
  @override
  int cellWidth(int row, int col) => 1;
}

void main() {
  test('a link wrapped over two rows is one link', () {
    final g = FakeGrid(['see https://example.', 'com/a/b. ok'], wrapped: {1});
    final lines = logicalLines(g);
    expect(lines, hasLength(1));
    final links = findLinks(lines.single);
    expect(links.single.text, 'https://example.com/a/b');
    expect(links.single.start, const Cell(0, 4));
    expect(links.single.last, const Cell(1, 6));
    expect(linkAt(g, const Cell(1, 2)), 'https://example.com/a/b');
    expect(linkAt(g, const Cell(1, 9)), isNull);
  });

  test('brackets and punctuation around links', () {
    final g = FakeGrid(['(https://x.org/a) https://en.wikipedia.org/wiki/A_(b), "http://h:8080/"'], width: 80);
    final links = findLinks(logicalLines(g).single).map((m) => m.text).toList();
    expect(links, ['https://x.org/a', 'https://en.wikipedia.org/wiki/A_(b)', 'http://h:8080/']);
  });

  test('only http and https open', () {
    expect(isOpenableLink('https://example.com'), isTrue);
    expect(isOpenableLink('javascript:alert(1)'), isFalse);
    expect(isOpenableLink('file:///etc/passwd'), isFalse);
    expect(isOpenableLink('https://'), isFalse);
    final g = FakeGrid(['ftp://a.b javascript:x'], width: 40);
    expect(findLinks(logicalLines(g).single), isEmpty);
  });

  test('search ignores case and finds every match', () {
    final g = FakeGrid(['Error one', 'no ERROR', 'fine'], width: 12);
    final hits = [for (final l in logicalLines(g)) ...findText(l, 'error')];
    expect(hits.map((h) => h.start), [const Cell(0, 0), const Cell(1, 3)]);
  });

  test('errors and IP addresses', () {
    final g = FakeGrid([
      'connect to 10.0.0.12:22 failed: Connection refused',
      'at 10:01:02 from fe80::1 and 2001:db8::/32, mac aa:bb:cc:dd:ee:ff, v1.2.3.4.5',
    ], width: 90);
    final lines = logicalLines(g);
    expect(findErrors(lines[0]).map((m) => m.text), ['failed', 'refused']);
    expect(findIps(lines[0]).map((m) => m.text), ['10.0.0.12:22']);
    expect(findIps(lines[1]).map((m) => m.text), ['fe80::1', '2001:db8::/32']);
  });

  test('a search from a wrapped row starts at its line', () {
    final g = FakeGrid(['abc', 'def', 'ghi'], width: 3, wrapped: {1, 2});
    final lines = logicalLines(g, from: 2, to: 2);
    expect(lines.single.text, 'abcdefghi');
    expect(findText(lines.single, 'cde').single.last, const Cell(1, 1));
  });
}
