/// Ctrl applied to the next key, for the key bar's Ctrl key: the bytes a
/// terminal sends for Ctrl held with that key.
library;

/// True for a key bar key that acts as the Ctrl modifier.
bool isCtrlKey(String label) => label.trim().toLowerCase() == 'ctrl';

List<int> withCtrl(List<int> bytes) {
  if (bytes.length == 1) {
    final c = bytes[0];
    if ((c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a)) return [c & 0x1f]; // letters
    const special = {
      0x20: 0x00, // space
      0x40: 0x00, // @
      0x32: 0x00, // 2
      0x5b: 0x1b, 0x33: 0x1b, // [ 3 = Esc
      0x5c: 0x1c, 0x34: 0x1c, // \ 4
      0x5d: 0x1d, 0x35: 0x1d, // ] 5
      0x5e: 0x1e, 0x36: 0x1e, // ^ 6
      0x5f: 0x1f, 0x37: 0x1f, 0x2f: 0x1f, // _ 7 /
      0x3f: 0x7f, 0x38: 0x7f, // ? 8
    };
    final mapped = special[c];
    return mapped == null ? bytes : [mapped];
  }
  if (bytes.length >= 3 && bytes[0] == 0x1b) {
    final s = String.fromCharCodes(bytes.sublist(1));
    // Arrows, Home, End: ESC [ X or ESC O X -> ESC [ 1 ; 5 X (Ctrl+Left jumps a word).
    final cursor = RegExp(r'^[\[O]([ABCDHF])$').firstMatch(s);
    if (cursor != null) return [0x1b, ...'[1;5${cursor[1]}'.codeUnits];
    // Delete, Page Up/Down...: ESC [ n ~ -> ESC [ n ; 5 ~
    final tilde = RegExp(r'^\[(\d+)~$').firstMatch(s);
    if (tilde != null) return [0x1b, ...'[${tilde[1]};5~'.codeUnits];
  }
  return bytes;
}
