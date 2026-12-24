import 'dart:async';

import 'package:flutter/foundation.dart';

/// One command waiting to be typed into a group of sessions.
class PendingBroadcast<T> {
  PendingBroadcast(this.command, this.at, this.targets);

  final String command;
  final DateTime at;
  final List<T> targets;
}

/// "Broadcast later": types one command into a set of open sessions at a
/// chosen time, on this device. It only fires when it's safe to:
/// - every target is still connected,
/// - the set wasn't changed since it was scheduled ([groupChanged]),
/// - it isn't more than [lateLimit] past the time (the phone slept, or the
///   app was stopped), so a stale command never lands by surprise.
/// Otherwise it's cancelled and [result] says why.
///
/// Pure Dart with an injectable clock, so it's tested without timers.
class BroadcastLater<T> extends ChangeNotifier {
  BroadcastLater({
    required this.isLive,
    required this.sendTo,
    this.describe,
    DateTime Function()? clock,
    this.useTimer = true,
  }) : _clock = clock ?? DateTime.now;

  final bool Function(T session) isLive;
  final void Function(T session, String command) sendTo;
  final String Function(T session)? describe;
  final DateTime Function() _clock;
  final bool useTimer;

  static const lateLimit = Duration(seconds: 30);
  static const maxAhead = Duration(hours: 24);

  PendingBroadcast<T>? pending;

  /// What happened to the last one ("Sent to 3 sessions", "Cancelled: ...").
  String? result;
  Timer? _timer;

  DateTime get now => _clock();

  /// Time left, or null when nothing is waiting.
  Duration? get remaining {
    final p = pending;
    if (p == null) return null;
    final left = p.at.difference(now);
    return left.isNegative ? Duration.zero : left;
  }

  bool waitingFor(T session) => pending?.targets.contains(session) ?? false;

  /// Throws [ArgumentError] for an empty command, no sessions, a time in
  /// the past or more than a day ahead.
  void schedule(String command, DateTime at, Iterable<T> targets) {
    final cmd = command.trim();
    final list = targets.toList();
    if (cmd.isEmpty) throw ArgumentError('Type a command to send.');
    if (cmd.contains('\n')) throw ArgumentError('Send one line at a time.');
    if (list.isEmpty) throw ArgumentError('Pick at least one session.');
    final t = now;
    if (!at.isAfter(t)) throw ArgumentError('Pick a time in the future.');
    if (at.difference(t) > maxAhead) throw ArgumentError('Pick a time within the next 24 hours.');
    pending = PendingBroadcast(cmd, at, list);
    result = null;
    _timer?.cancel();
    if (useTimer) _timer = Timer.periodic(const Duration(seconds: 1), (_) => tick());
    notifyListeners();
  }

  void cancel([String reason = 'Cancelled']) {
    if (pending == null) return;
    pending = null;
    result = reason;
    _stop();
  }

  /// The broadcast group was edited, or a session closed: a waiting
  /// command is cancelled rather than sent to a different set.
  void groupChanged(Iterable<T> group) {
    final p = pending;
    if (p == null) return;
    final current = group.toSet();
    if (p.targets.length > 1 && (current.length != p.targets.length || !p.targets.every(current.contains))) {
      cancel('Cancelled: the broadcast group changed');
    }
  }

  void clearResult() {
    result = null;
    notifyListeners();
  }

  /// Checks the clock (every second, or by tests).
  void tick() {
    final p = pending;
    if (p == null) return;
    final t = now;
    for (final s in p.targets) {
      if (!isLive(s)) {
        final name = describe?.call(s);
        cancel('Cancelled: ${name ?? 'a session'} disconnected');
        return;
      }
    }
    if (t.isBefore(p.at)) {
      notifyListeners(); // the countdown
      return;
    }
    if (t.difference(p.at) > lateLimit) {
      cancel('Cancelled: it was due at ${_hm(p.at)} but couldn\'t be sent on time');
      return;
    }
    for (final s in p.targets) {
      sendTo(s, p.command);
    }
    pending = null;
    result = 'Sent "${p.command}" to ${p.targets.length} session${p.targets.length == 1 ? '' : 's'} at ${_hm(t)}';
    _stop();
  }

  void _stop() {
    _timer?.cancel();
    _timer = null;
    notifyListeners();
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  static String _hm(DateTime t) => '${t.hour.toString().padLeft(2, '0')}:${t.minute.toString().padLeft(2, '0')}';
}

/// "4:05" / "1:02:30" for a countdown.
String countdown(Duration d) {
  final h = d.inHours, m = d.inMinutes % 60, s = d.inSeconds % 60;
  final ss = s.toString().padLeft(2, '0');
  return h > 0 ? '$h:${m.toString().padLeft(2, '0')}:$ss' : '$m:$ss';
}

/// The next time [hour]:[minute] happens after [from] (today or tomorrow).
DateTime nextAt(DateTime from, int hour, int minute) {
  var t = DateTime(from.year, from.month, from.day, hour, minute);
  if (!t.isAfter(from)) t = DateTime(from.year, from.month, from.day + 1, hour, minute);
  return t;
}
