import 'dart:async';

import 'package:flutter/material.dart';

/// Keys that repeat while held, like on a hardware keyboard: arrows,
/// Backspace, Delete, Home/End and Page Up/Down. Enter, Esc, Tab and
/// Ctrl combinations never repeat, so a long press can't run something twice.
bool repeatsWhenHeld(List<int> bytes) {
  if (bytes.length == 1) return bytes[0] == 0x7f || bytes[0] == 0x08; // Backspace
  if (bytes.length < 3 || bytes[0] != 0x1b) return false;
  final s = String.fromCharCodes(bytes.sublist(1));
  // ESC [ A..D / ESC O A..D (arrows, also with modifiers: ESC [ 1 ; 5 C),
  // ESC [ H / F / 1~ / 4~ (Home, End), ESC [ 3~ (Delete), ESC [ 5~ / 6~ (pages).
  return RegExp(r'^(\[|O)(\d+(;\d+)?)?[ABCDHF]$').hasMatch(s) || RegExp(r'^\[[13456](;\d+)?~$').hasMatch(s);
}

/// Wraps a key: a tap presses once (through [child]'s own onPressed); with
/// [repeat], holding it presses at once and then every [interval] until
/// released. Swiping across the bar is a drag, not a hold, so it never presses.
class RepeatKey extends StatefulWidget {
  const RepeatKey({
    super.key,
    required this.repeat,
    required this.onPress,
    required this.child,
    this.interval = const Duration(milliseconds: 60),
  });

  final bool repeat;
  final VoidCallback onPress;
  final Widget child;
  final Duration interval;

  @override
  State<RepeatKey> createState() => _RepeatKeyState();
}

class _RepeatKeyState extends State<RepeatKey> {
  Timer? _timer;

  void _start() {
    widget.onPress();
    _timer?.cancel();
    _timer = Timer.periodic(widget.interval, (_) => widget.onPress());
  }

  void _stop() {
    _timer?.cancel();
    _timer = null;
  }

  @override
  void dispose() {
    _stop();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.repeat) return widget.child;
    return GestureDetector(
      onLongPressStart: (_) => _start(),
      onLongPressEnd: (_) => _stop(),
      onLongPressCancel: _stop,
      child: widget.child,
    );
  }
}
