import 'dart:async';
import 'dart:convert';
import 'dart:io' show Platform;
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/gestures.dart' show PointerDeviceKind, kPrimaryButton, kTouchSlop;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:xterm/xterm.dart';

import '../app_state.dart';
import '../broadcast_later.dart';
import '../native.dart';
import '../rust/api.dart';
import '../terminal_find.dart';
import '../terminal_session.dart';
import '../terminal_style.dart';
import '../terminal_text.dart';
import '../widgets/key_bar.dart';
import '../widgets/suggestion_bar.dart';

/// Opens [host]. If it already has a live session, asks whether to resume
/// it or start a new one.
Future<void> openTerminal(BuildContext context, AppState state, HostDto host) async {
  final open = state.sessions.where((s) => s.host.id == host.id && !s.ended).toList();
  TerminalSession? session;
  if (open.isEmpty) {
    session = state.openSession(host);
  } else {
    session = await showModalBottomSheet<TerminalSession>(
      context: context,
      builder: (ctx) => SafeArea(
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          for (final (i, s) in open.indexed)
            ListTile(
              leading: const Icon(Icons.terminal, color: Color(0xFF2ECC71)),
              title: Text('Resume session ${i + 1}'),
              subtitle: Text(s.status.isEmpty ? 'Active' : s.status),
              onTap: () => Navigator.pop(ctx, s),
            ),
          ListTile(
            leading: const Icon(Icons.add),
            title: const Text('New session'),
            onTap: () => Navigator.pop(ctx, state.openSession(host)),
          ),
        ]),
      ),
    );
  }
  if (session != null && context.mounted) await showSession(context, state, session);
}

/// Shows an existing session's terminal.
Future<void> showSession(BuildContext context, AppState state, TerminalSession session) =>
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => TerminalScreen(state: state, session: session)));

/// Displays a [TerminalSession]. Leaving this screen keeps the session
/// running; the X in the session bar ends it.
class TerminalScreen extends StatefulWidget {
  const TerminalScreen({super.key, required this.state, required this.session});
  final AppState state;
  final TerminalSession session;

  @override
  State<TerminalScreen> createState() => _TerminalScreenState();
}

class _TerminalScreenState extends State<TerminalScreen> {
  /// Sessions on screen: one, or two when split. [_focused] is the one the
  /// keyboard, key bar, suggestions and tab row act on.
  late final List<TerminalSession> _panes = [widget.session];
  int _focused = 0;

  /// Split direction: null (one pane), horizontal (side by side) or
  /// vertical (top and bottom).
  Axis? _split;

  final _controllers = [TerminalController(), TerminalController()];
  final _focusNodes = [FocusNode(), FocusNode()];

  TerminalSession get s => _panes[_focused];

  GlobalObjectKey<TerminalPaneState> _paneKey(TerminalSession x) => GlobalObjectKey<TerminalPaneState>(x);
  TerminalPaneState? get _pane0 => _paneKey(s).currentState;

  // ------------------------------------------------------------ search bar

  bool _searching = false;
  final _query = TextEditingController();
  final _queryFocus = FocusNode();
  FindMode _mode = FindMode.text;
  int _hitCount = 0;
  Timer? _searchTimer;

  void _toggleSearch() {
    setState(() => _searching = !_searching);
    if (_searching) {
      _queryFocus.requestFocus();
      _runSearch();
    } else {
      _pane0?.clearSearch();
      _focusPane(_focused);
    }
  }

  void _queueSearch() {
    _searchTimer?.cancel();
    _searchTimer = Timer(const Duration(milliseconds: 250), _runSearch);
  }

  void _runSearch() {
    final n = _pane0?.search(_query.text, _mode) ?? 0;
    if (mounted) setState(() => _hitCount = n);
  }

  void _step(int d) {
    _pane0?.step(d);
    setState(() {});
  }

  Widget _searchBar() {
    final pane = _pane0;
    final at = pane == null || pane.currentHit < 0 ? 0 : pane.currentHit + 1;
    return Material(
      color: const Color(0xFF20243A),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(8, 4, 4, 4),
        child: Row(children: [
          Expanded(
            child: TextField(
              controller: _query,
              focusNode: _queryFocus,
              enabled: _mode == FindMode.text,
              style: const TextStyle(color: Colors.white),
              decoration: InputDecoration(
                isDense: true,
                hintText: switch (_mode) {
                  FindMode.text => 'Find in scrollback',
                  FindMode.errors => 'Errors and failures',
                  FindMode.ips => 'IP addresses',
                },
              ),
              onChanged: (_) => _queueSearch(),
              onSubmitted: (_) => _step(HardwareKeyboard.instance.isShiftPressed ? 1 : -1),
            ),
          ),
          const SizedBox(width: 4),
          PopupMenuButton<FindMode>(
            tooltip: 'What to find',
            initialValue: _mode,
            icon: Icon(switch (_mode) {
              FindMode.text => Icons.text_fields,
              FindMode.errors => Icons.error_outline,
              FindMode.ips => Icons.lan_outlined,
            }),
            onSelected: (m) {
              setState(() => _mode = m);
              _runSearch();
            },
            itemBuilder: (_) => const [
              PopupMenuItem(value: FindMode.text, child: Text('Text')),
              PopupMenuItem(value: FindMode.errors, child: Text('Errors')),
              PopupMenuItem(value: FindMode.ips, child: Text('IP addresses')),
            ],
          ),
          Text(_hitCount == 0 ? 'None' : '$at/$_hitCount', style: const TextStyle(color: Colors.white70)),
          IconButton(tooltip: 'Older', onPressed: _hitCount == 0 ? null : () => _step(-1), icon: const Icon(Icons.keyboard_arrow_up)),
          IconButton(tooltip: 'Newer', onPressed: _hitCount == 0 ? null : () => _step(1), icon: const Icon(Icons.keyboard_arrow_down)),
          IconButton(tooltip: 'Close', onPressed: _toggleSearch, icon: const Icon(Icons.close)),
        ]),
      ),
    );
  }

  // ------------------------------------------------------------ links

  Future<void> _openLink(String url) async {
    final choice = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Open link?'),
        content: SelectableText(url, style: const TextStyle(fontFamily: 'monospace')),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          TextButton(onPressed: () => Navigator.pop(ctx, 'copy'), child: const Text('Copy')),
          FilledButton(onPressed: () => Navigator.pop(ctx, 'open'), child: const Text('Open')),
        ],
      ),
    );
    if (choice == 'copy') {
      await Native.copyText(url);
      _toast('Link copied');
    } else if (choice == 'open' && !await Native.openUrl(url)) {
      _toast('No app could open the link');
    }
  }

  // ------------------------------------------------------------ health card

  Widget _healthCard(TerminalSession t) {
    final h = t.health;
    final style = const TextStyle(color: Colors.white, fontSize: 13);
    final parts = <Widget>[];
    void add(IconData icon, String text, {Color? color}) => parts.add(Row(mainAxisSize: MainAxisSize.min, children: [
          Icon(icon, size: 15, color: color ?? Colors.white70),
          const SizedBox(width: 3),
          Text(text, style: style.copyWith(color: color)),
        ]));
    if (t.healthLoading && h == null) {
      add(Icons.monitor_heart_outlined, 'Checking ${t.host.label}…');
    } else if (t.healthError != null) {
      add(Icons.monitor_heart_outlined, 'Health check failed', color: Colors.orange.shade300);
    } else if (h != null) {
      if (h.uptime != null) add(Icons.schedule, h.uptime!.replaceFirst(RegExp(r'^up\s+'), ''));
      final load = h.load;
      if (load != null && load.length == 3) add(Icons.speed, load.map((v) => v.toStringAsFixed(2)).join(' '));
      if (h.diskUsedPercent != null) {
        final used = h.diskUsedPercent!;
        add(Icons.storage, '$used% used${h.diskFree == null ? '' : ', ${h.diskFree} free'}',
            color: used >= 90 ? Colors.red.shade300 : (used >= 80 ? Colors.orange.shade300 : null));
      }
      if (h.updates != null) {
        add(Icons.system_update_alt, h.updates == 0 ? 'Up to date' : '${h.updates} update${h.updates == 1 ? '' : 's'}',
            color: h.updates! > 0 ? Colors.lightBlue.shade200 : null);
      }
      if (parts.isEmpty) add(Icons.monitor_heart_outlined, 'No health details (the check needs a Linux or BSD shell)');
    }
    return Material(
      color: const Color(0xFF1E2A3A),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(10, 2, 0, 2),
        child: Row(children: [
          Expanded(child: Wrap(spacing: 12, runSpacing: 2, children: parts)),
          IconButton(
            tooltip: 'Check again',
            visualDensity: VisualDensity.compact,
            onPressed: t.healthLoading ? null : t.refreshHealth,
            icon: const Icon(Icons.refresh, size: 18, color: Colors.white70),
          ),
          IconButton(
            tooltip: 'Hide',
            visualDensity: VisualDensity.compact,
            onPressed: () => setState(() => t.healthDismissed = true),
            icon: const Icon(Icons.close, size: 18, color: Colors.white70),
          ),
        ]),
      ),
    );
  }
  TerminalController get terminalController => _controllers[_focused];
  final _activeTab = GlobalKey();

  /// Shows [next] in the focused pane (or focuses the pane already showing it).
  void _switchTo(TerminalSession next) {
    final at = _panes.indexWhere((p) => identical(p, next));
    setState(() {
      if (at >= 0) {
        _focused = at;
      } else {
        _panes[_focused] = next;
      }
    });
    _focusPane(_focused);
    _revealActiveTab();
    if (_searching) WidgetsBinding.instance.addPostFrameCallback((_) => mounted ? _runSearch() : null);
  }

  void _focusPane(int i) {
    if (i >= _panes.length) return;
    final moved = _focused != i;
    if (moved) setState(() => _focused = i);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (!_searching) _focusNodes[i].requestFocus();
      // The search follows the pane in use.
      if (_searching && moved) _runSearch();
    });
  }

  /// Off → side by side → top and bottom → off. The second pane shows
  /// another open session, or a new one to the same host if there is none.
  void _cycleSplit() {
    // Read the current session before touching _panes: `s` reads _panes,
    // and reading it after clear() threw, leaving the screen with no panes.
    final current = s;
    setState(() {
      switch (_split) {
        case null:
          final other = widget.state.sessions.where((x) => !identical(x, current)).firstOrNull ??
              widget.state.openSession(current.host);
          _panes
            ..clear()
            ..addAll([current, other]);
          _focused = 1;
          _split = Axis.horizontal;
        case Axis.horizontal:
          _split = Axis.vertical;
        case Axis.vertical:
          _panes
            ..clear()
            ..add(current);
          _focused = 0;
          _split = null;
      }
    });
    _focusPane(_focused);
  }

  /// One pane of the screen; tapping it gives it the keyboard.
  Widget _pane(int i) {
    final focused = i == _focused;
    final pane = Listener(
      onPointerDown: (_) => _focusPane(i),
      // Windows: selecting text with the mouse copies it on release (the
      // highlight stays until the next click), like PuTTY.
      onPointerUp: (e) {
        if (Platform.isWindows && e.kind == PointerDeviceKind.mouse && _controllers[i].selection != null) {
          _copySelection(clear: false);
        }
      },
      child: TerminalPane(
        terminal: _panes[i].terminal,
        key: _paneKey(_panes[i]),
        controller: _controllers[i],
        focusNode: _focusNodes[i],
        autofocus: focused,
        style: terminalStyle(widget.state.terminalFontSize),
        onZoom: _zoom,
        onKey: _suggestionKey,
        onCopy: _copySelection,
        // Windows: right-click pastes.
        onRightClick: Platform.isWindows ? _paste : null,
        onLink: _openLink,
      ),
    );
    if (_split == null) return pane;
    return DecoratedBox(
      position: DecorationPosition.foreground,
      decoration: BoxDecoration(
        border: Border.all(color: focused ? const Color(0xFF2ECC71) : Colors.white12, width: focused ? 1.5 : 1),
      ),
      child: pane,
    );
  }

  void _revealActiveTab() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final ctx = _activeTab.currentContext;
      if (ctx != null) {
        Scrollable.ensureVisible(ctx, alignment: 0.5, duration: const Duration(milliseconds: 200));
      }
    });
  }

  @override
  void initState() {
    super.initState();
    _revealActiveTab();
  }

  /// Opens another session to the current host and switches to it.
  void _newSession() => _switchTo(widget.state.openSession(s.host));
  MyTerm get core => widget.state.core;

  @override
  void dispose() {
    for (final c in _controllers) {
      c.dispose();
    }
    for (final f in _focusNodes) {
      f.dispose();
    }
    _searchTimer?.cancel();
    _query.dispose();
    _queryFocus.dispose();
    super.dispose();
  }

  void _toast(String msg) {
    if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
  }

  /// Spec 3.5 C: secure "Type password".
  Future<void> typePassword(String? credentialId) async {
    final id = s.sessionId;
    if (id == null) return;
    var override = false;
    try {
      var r = core.typePassword(sessionId: id, credentialId: credentialId, overridePrompt: false, confirmed: false);
      if (r == InjectDto.askOverride) {
        if (!await _ask('No password prompt detected', 'Type the password anyway?')) return;
        override = true;
        r = core.typePassword(sessionId: id, credentialId: credentialId, overridePrompt: true, confirmed: false);
      }
      if (r == InjectDto.needConfirmation) {
        if (!await Native.confirmUser('Type password into ${s.host.label}')) return;
        r = core.typePassword(sessionId: id, credentialId: credentialId, overridePrompt: override, confirmed: true);
      }
      final msg = switch (r) {
        InjectDto.refusedNeverAutoType => 'This credential is set to never be auto-typed.',
        InjectDto.refusedOneTimeCode => 'This prompt wants a one-time code, not a password.',
        _ => null,
      };
      if (msg != null) _toast(msg);
    } catch (e) {
      _toast('$e');
    }
  }

  Future<bool> _ask(String title, String body) async =>
      await showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: Text(title),
          content: Text(body),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Type it')),
          ],
        ),
      ) ??
      false;

  Future<void> runSnippet(String snippetId) async {
    final snippet = core.listSnippets().where((x) => x.id == snippetId).firstOrNull;
    if (snippet == null) return;
    final values = <String, String>{};
    for (final p in snippet.params) {
      final v = await _promptText('Value for $p');
      if (v == null) return;
      values[p] = v;
    }
    final line = core.renderSnippet(snippetId: snippetId, values: values);
    if (line != null) s.send(Uint8List.fromList(utf8.encode(line)));
  }

  Future<String?> _promptText(String label) {
    final c = TextEditingController();
    return showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(label),
        content: TextField(controller: c, autofocus: true),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.pop(ctx, c.text), child: const Text('OK')),
        ],
      ),
    );
  }

  Future<void> _copySelection({bool clear = true}) async {
    final sel = terminalController.selection;
    if (sel == null) return;
    final text = s.terminal.buffer.getText(sel).trimRight();
    if (clear) terminalController.clearSelection();
    if (text.isEmpty) return;
    await Native.copyText(text);
    _toast('Copied ${text.length} characters');
  }

  /// Pastes the clipboard into the session (bracketed paste when the shell asks for it).
  Future<void> _paste() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final text = data?.text;
    if (text == null || text.isEmpty || !s.isLive) return;
    s.terminal.paste(text);
  }

  /// Keyboard use of the suggestion bar: Tab / Shift+Tab move the highlight,
  /// Enter runs the highlighted one, Esc drops the highlight. Tab reaches the
  /// shell as usual when there are no suggestions (and from the key bar).
  KeyEventResult _suggestionKey(KeyEvent event) {
    final key = event.logicalKey;
    final kb = HardwareKeyboard.instance;
    if (key == LogicalKeyboardKey.keyF && kb.isControlPressed && kb.isShiftPressed) {
      if (event is KeyDownEvent) _toggleSearch();
      return KeyEventResult.handled;
    }
    if (event is KeyUpEvent) {
      return (key == LogicalKeyboardKey.tab && s.suggestions.isNotEmpty) ||
              (key == LogicalKeyboardKey.enter && s.selected != null)
          ? KeyEventResult.handled
          : KeyEventResult.ignored;
    }
    if (key == LogicalKeyboardKey.tab && s.suggestions.isNotEmpty) {
      s.selectNext(back: HardwareKeyboard.instance.isShiftPressed);
      return KeyEventResult.handled;
    }
    final sel = s.selected;
    if (sel != null) {
      if (key == LogicalKeyboardKey.enter || key == LogicalKeyboardKey.numpadEnter) {
        s.accept(s.suggestions[sel]);
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.escape) {
        s.clearSelection();
        return KeyEventResult.handled;
      }
      s.clearSelection(); // any other key: back to plain typing
    }
    return KeyEventResult.ignored;
  }

  /// Choose which sessions receive the same typing.
  Future<void> _broadcastSheet() async {
    final st = widget.state;
    final live = st.sessions.where((x) => !x.ended).toList();
    final picked = st.broadcasting ? {...st.broadcast} : {s};
    await showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setSheet) => SafeArea(
          child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
            const ListTile(
              leading: Icon(Icons.cell_tower, color: Colors.amber),
              title: Text('Type in several sessions at once'),
              subtitle: Text('Typing, the key bar, paste, snippets and suggestions go to every ticked session. '
                  'Stored passwords are never broadcast.'),
            ),
            for (final x in live)
              CheckboxListTile(
                value: picked.contains(x),
                title: Text(_SessionTabs.titleFor(st.sessions, x)),
                subtitle: Text(x.isLive ? (identical(x, s) ? 'This tab' : 'Connected') : 'Connecting'),
                onChanged: (v) => setSheet(() => v == true ? picked.add(x) : picked.remove(x)),
              ),
            OverflowBar(alignment: MainAxisAlignment.end, children: [
              TextButton(
                onPressed: () => setSheet(() => picked
                  ..clear()
                  ..addAll(live)),
                child: const Text('All'),
              ),
              TextButton.icon(
                icon: const Icon(Icons.schedule, size: 18),
                onPressed: picked.isEmpty || picked.any((x) => !x.isLive)
                    ? null
                    : () async {
                        Navigator.pop(ctx);
                        await _sendLater(picked.toList());
                      },
                label: const Text('Send at…'),
              ),
              TextButton(
                onPressed: () {
                  st.setBroadcast(const []);
                  Navigator.pop(ctx);
                },
                child: const Text('Off'),
              ),
              FilledButton(
                onPressed: picked.length < 2
                    ? null
                    : () {
                        st.setBroadcast(picked);
                        Navigator.pop(ctx);
                      },
                child: Text('Broadcast to ${picked.length}'),
              ),
            ]),
          ]),
        ),
      ),
    );
  }

  /// Broadcast later: one command typed into [targets] at a chosen time.
  Future<void> _sendLater(List<TerminalSession> targets) async {
    final later = widget.state.broadcastLater;
    final cmd = TextEditingController();
    Duration? after = const Duration(minutes: 5);
    TimeOfDay? atTime;
    String? error;
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setD) {
          DateTime when() {
            final now = later.now;
            if (atTime != null) return nextAt(now, atTime!.hour, atTime!.minute);
            return now.add(after!);
          }

          String hm(DateTime t) => '${t.hour.toString().padLeft(2, '0')}:${t.minute.toString().padLeft(2, '0')}';
          final t = when();
          final tomorrow = t.day != later.now.day;
          return AlertDialog(
            title: Text('Send to ${targets.length} session${targets.length == 1 ? '' : 's'} later'),
            content: SingleChildScrollView(
              child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
                TextField(
                  controller: cmd,
                  autofocus: true,
                  autocorrect: false,
                  enableSuggestions: false,
                  style: const TextStyle(fontFamily: 'monospace'),
                  decoration: InputDecoration(labelText: 'Command', hintText: 'sudo apt upgrade -y', errorText: error),
                ),
                const SizedBox(height: 12),
                Wrap(spacing: 6, runSpacing: 6, children: [
                  for (final d in const [Duration(minutes: 1), Duration(minutes: 5), Duration(minutes: 15), Duration(hours: 1)])
                    ChoiceChip(
                      label: Text(d.inHours > 0 ? 'In ${d.inHours} h' : 'In ${d.inMinutes} min'),
                      selected: atTime == null && after == d,
                      onSelected: (_) => setD(() {
                        after = d;
                        atTime = null;
                      }),
                    ),
                  ChoiceChip(
                    label: Text(atTime == null ? 'At a time…' : 'At ${atTime!.format(ctx)}'),
                    selected: atTime != null,
                    onSelected: (_) async {
                      final picked = await showTimePicker(context: ctx, initialTime: TimeOfDay.fromDateTime(later.now.add(const Duration(hours: 1))));
                      if (picked != null) setD(() => atTime = picked);
                    },
                  ),
                ]),
                const SizedBox(height: 12),
                Text('Sends at ${hm(t)}${tomorrow ? ' tomorrow' : ''} to: ${targets.map((x) => _SessionTabs.titleFor(widget.state.sessions, x)).join(', ')}.'),
                const SizedBox(height: 8),
                Text(
                  'Keep MyTerm open (in the background is fine). It\'s cancelled, not sent, if a session disconnects, '
                  'the broadcast group changes, or the phone can\'t send it within 30 seconds of the time.',
                  style: Theme.of(ctx).textTheme.bodySmall,
                ),
              ]),
            ),
            actions: [
              TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
              FilledButton(
                onPressed: () {
                  try {
                    later.schedule(cmd.text, when(), targets);
                    Navigator.pop(ctx, true);
                  } on ArgumentError catch (e) {
                    setD(() => error = e.message.toString());
                  }
                },
                child: const Text('Schedule'),
              ),
            ],
          );
        },
      ),
    );
    cmd.dispose();
    if (ok == true && mounted) {
      ScaffoldMessenger.of(context).showSnackBar(const SnackBar(content: Text('Scheduled: the countdown shows above the terminal.')));
    }
  }

  Widget _laterBanner(TerminalSession s) {
    final later = widget.state.broadcastLater;
    final p = later.pending;
    if (p != null && later.waitingFor(s)) {
      return Material(
        color: Colors.lightBlue.shade800,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
          child: Row(children: [
            const Icon(Icons.schedule, size: 16, color: Colors.white),
            const SizedBox(width: 8),
            Expanded(
              child: Text(
                '${p.command}  →  ${p.targets.length} session${p.targets.length == 1 ? '' : 's'} in ${countdown(later.remaining ?? Duration.zero)}',
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(color: Colors.white, fontFamily: 'monospace'),
              ),
            ),
            TextButton(
              style: TextButton.styleFrom(
                foregroundColor: Colors.white,
                visualDensity: VisualDensity.compact,
                tapTargetSize: MaterialTapTargetSize.shrinkWrap,
              ),
              onPressed: later.cancel,
              child: const Text('Cancel'),
            ),
          ]),
        ),
      );
    }
    final r = later.result;
    if (r == null) return const SizedBox.shrink();
    return MaterialBanner(
      content: Text(r),
      actions: [TextButton(onPressed: later.clearResult, child: const Text('OK'))],
    );
  }

  /// Text size: +1, -1, or 0 for the default.
  void _zoom(int step) {
    final st = widget.state;
    st.terminalFontSize = step == 0 ? defaultTerminalFontSize : st.terminalFontSize + step;
  }

  Future<void> _textSizeSheet() => showModalBottomSheet<void>(
        context: context,
        builder: (ctx) => SafeArea(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(16, 16, 16, 8),
            child: TextSizeControl(state: widget.state),
          ),
        ),
      );

  /// Closes [target] (the current session by default). Moves to a
  /// neighbouring tab, or leaves the screen when it was the last one.
  void _close([TerminalSession? target]) {
    final closing = target ?? s;
    final list = widget.state.sessions;
    final i = list.indexOf(closing);
    widget.state.closeSession(closing);
    final pane = _panes.indexWhere((p) => identical(p, closing));
    if (pane >= 0 && _panes.length > 1) {
      // Closing one half of a split: the other half takes the screen.
      setState(() {
        _panes.removeAt(pane);
        _focused = 0;
        _split = null;
      });
      _focusPane(0);
      return;
    }
    if (!identical(closing, s)) {
      setState(() {});
      return;
    }
    if (list.isEmpty) {
      Navigator.pop(context);
    } else {
      _switchTo(list[i.clamp(0, list.length - 1)]);
    }
  }

  @override
  Widget build(BuildContext context) {
    final keybars = core.builtinKeybars();
    final profile = keybars.firstWhere(
      (k) => k.id == (s.host.keybarProfileId ?? widget.state.keybarProfileId),
      orElse: () => keybars.first,
    );
    return Scaffold(
      backgroundColor: const Color(0xFF151827),
      body: SafeArea(
        child: ListenableBuilder(
          listenable: Listenable.merge([..._panes, widget.state, widget.state.broadcastLater]),
          builder: (context, _) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            if (s.status.isNotEmpty)
              MaterialBanner(
                content: Text(s.status),
                actions: [
                  if (s.ended) TextButton(onPressed: () => s.connect(), child: const Text('Reconnect')),
                  if (s.reconnecting) TextButton(onPressed: s.reconnectNow, child: const Text('Retry now')),
                  TextButton(onPressed: _close, child: const Text('Close')),
                ],
              ),
            if (widget.state.broadcasting && widget.state.broadcast.contains(s))
              Material(
                color: Colors.amber.shade800,
                child: InkWell(
                  onTap: _broadcastSheet,
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
                    child: Row(children: [
                      const Icon(Icons.cell_tower, size: 16, color: Colors.black),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text('Typing goes to ${widget.state.broadcast.length} sessions',
                            style: const TextStyle(color: Colors.black, fontWeight: FontWeight.w600)),
                      ),
                      TextButton(
                        style: TextButton.styleFrom(
                          foregroundColor: Colors.black,
                          visualDensity: VisualDensity.compact,
                          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                        ),
                        onPressed: () => widget.state.setBroadcast(const []),
                        child: const Text('Stop'),
                      ),
                    ]),
                  ),
                ),
              ),
            _laterBanner(s),
            if (s.host.healthCard == true && !s.healthDismissed && (s.health != null || s.healthLoading || s.healthError != null))
              _healthCard(s),
            if (_searching) _searchBar(),
            Expanded(
              child: _split == null
                  ? _pane(0)
                  : Flex(direction: _split!, children: [
                      Expanded(child: _pane(0)),
                      Expanded(child: _pane(1)),
                    ]),
            ),
            SuggestionBar(suggestions: s.suggestions, selected: s.selected, onAccept: s.accept),
            _SessionTabs(
              sessions: widget.state.sessions,
              current: s,
              activeKey: _activeTab,
              onBack: () => Navigator.pop(context),
              onSelect: _switchTo,
              onClose: _close,
              onNew: _newSession,
              onPaste: _paste,
              onTextSize: _textSizeSheet,
              split: _split,
              onSplit: _cycleSplit,
              broadcast: widget.state.broadcasting ? widget.state.broadcast : const {},
              onBroadcast: _broadcastSheet,
              searching: _searching,
              onSearch: _toggleSearch,
            ),
            KeyBar(
              profile: profile,
              onBytes: s.sendKey,
              onSnippet: runSnippet,
              onTypePassword: typePassword,
              ctrl: s.ctrl,
            ),
          ]),
        ),
      ),
    );
  }
}

/// Back button, a scrollable row of open sessions (tap to switch, x to
/// close), and + for another session to the current host.
class _SessionTabs extends StatelessWidget {
  const _SessionTabs({
    required this.sessions,
    required this.current,
    required this.activeKey,
    required this.onBack,
    required this.onSelect,
    required this.onClose,
    required this.onNew,
    required this.onPaste,
    required this.onTextSize,
    required this.split,
    required this.onSplit,
    required this.broadcast,
    required this.onBroadcast,
    required this.searching,
    required this.onSearch,
  });

  final List<TerminalSession> sessions;
  final TerminalSession current;
  final Key activeKey;
  final VoidCallback onBack;
  final void Function(TerminalSession) onSelect;
  final void Function(TerminalSession) onClose;
  final VoidCallback onNew;
  final VoidCallback onPaste;
  final VoidCallback onTextSize;
  final Axis? split;
  final VoidCallback onSplit;
  final Set<TerminalSession> broadcast;
  final VoidCallback onBroadcast;
  final bool searching;
  final VoidCallback onSearch;

  /// "user@host", with a number when the same host is open more than once.
  static String titleFor(List<TerminalSession> sessions, TerminalSession t) {
    final base = '${t.host.username.isEmpty ? '' : '${t.host.username}@'}${t.host.label}';
    final same = sessions.where((x) => x.host.id == t.host.id).toList();
    return same.length > 1 ? '$base (${same.indexOf(t) + 1})' : base;
  }

  static final _compact = IconButton.styleFrom(
    minimumSize: const Size(33, 33),
    fixedSize: const Size(33, 33),
    padding: EdgeInsets.zero,
    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
  );

  String _title(TerminalSession t) => titleFor(sessions, t);

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 2, 4, 2),
      child: Row(children: [
        IconButton.filledTonal(
          style: _compact,
          iconSize: 20,
          onPressed: onBack,
          tooltip: 'Back (sessions keep running)',
          icon: const Icon(Icons.chevron_left),
        ),
        const SizedBox(width: 4),
        Expanded(
          child: SizedBox(
            height: 33, // was 44
            child: ListView.separated(
              scrollDirection: Axis.horizontal,
              itemCount: sessions.length,
              separatorBuilder: (_, __) => const SizedBox(width: 4),
              itemBuilder: (context, i) {
                final t = sessions[i];
                final active = identical(t, current);
                return _Tab(
                  key: active ? activeKey : ObjectKey(t),
                  title: broadcast.contains(t) ? '📡 ${_title(t)}' : _title(t),
                  active: active,
                  live: t.isLive,
                  onTap: () => onSelect(t),
                  onClose: () => onClose(t),
                );
              },
            ),
          ),
        ),
        const SizedBox(width: 4),
        IconButton.filledTonal(
          style: _compact,
          iconSize: 18,
          onPressed: onSearch,
          tooltip: 'Find in scrollback (Ctrl+Shift+F)',
          isSelected: searching,
          icon: const Icon(Icons.search),
        ),
        const SizedBox(width: 4),
        IconButton.filledTonal(
          style: _compact,
          iconSize: 18,
          onPressed: onBroadcast,
          tooltip: 'Type in several sessions at once',
          isSelected: broadcast.isNotEmpty,
          icon: const Icon(Icons.cell_tower),
          selectedIcon: const Icon(Icons.cell_tower, color: Colors.amber),
        ),
        const SizedBox(width: 4),
        IconButton.filledTonal(
          style: _compact,
          iconSize: 18,
          onPressed: onSplit,
          tooltip: switch (split) {
            null => 'Split: side by side',
            Axis.horizontal => 'Split: top and bottom',
            Axis.vertical => 'One session',
          },
          icon: Icon(switch (split) {
            null => Icons.vertical_split,
            Axis.horizontal => Icons.horizontal_split,
            Axis.vertical => Icons.crop_square,
          }),
        ),
        const SizedBox(width: 4),
        IconButton.filledTonal(
          style: _compact,
          iconSize: 18,
          onPressed: onTextSize,
          tooltip: 'Text size (Ctrl + = / - / 0)',
          icon: const Icon(Icons.format_size),
        ),
        const SizedBox(width: 4),
        IconButton.filledTonal(
          style: _compact,
          iconSize: 18,
          onPressed: onPaste,
          tooltip: 'Paste',
          icon: const Icon(Icons.content_paste),
        ),
        const SizedBox(width: 4),
        IconButton.filledTonal(
          style: _compact,
          iconSize: 20,
          onPressed: onNew,
          tooltip: 'New session to this host',
          icon: const Icon(Icons.add),
        ),
      ]),
    );
  }
}

class _Tab extends StatelessWidget {
  const _Tab({
    super.key,
    required this.title,
    required this.active,
    required this.live,
    required this.onTap,
    required this.onClose,
  });

  final String title;
  final bool active;
  final bool live;
  final VoidCallback onTap;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    const green = Color(0xFF2ECC71);
    final colour = live ? green : Colors.grey;
    return Material(
      color: active ? const Color(0xFF173A2F) : const Color(0xFF22263A),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: active ? const BorderSide(color: green, width: 1) : BorderSide.none,
      ),
      child: InkWell(
        borderRadius: BorderRadius.circular(16),
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.only(left: 8),
          child: Row(mainAxisSize: MainAxisSize.min, children: [
            Icon(Icons.terminal, color: colour, size: 14),
            const SizedBox(width: 4),
            ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 180),
              child: Text(
                title,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(color: active ? green : colour.withValues(alpha: 0.8)),
              ),
            ),
            IconButton(
              constraints: const BoxConstraints.tightFor(width: 28, height: 28),
              padding: EdgeInsets.zero,
              tooltip: 'Close session',
              icon: Icon(Icons.close, size: 16, color: colour),
              onPressed: onClose,
            ),
          ]),
        ),
      ),
    );
  }
}

/// A − / size / + row with a slider and a reset. Used in Settings and in the
/// terminal's Aa sheet; changes apply to open terminals at once.
class TextSizeControl extends StatelessWidget {
  const TextSizeControl({super.key, required this.state});
  final AppState state;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: state,
      builder: (context, _) {
        final size = state.terminalFontSize;
        return Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          Row(children: [
            const Icon(Icons.format_size),
            const SizedBox(width: 12),
            const Expanded(child: Text('Terminal text size')),
            TextButton(
              onPressed: size == defaultTerminalFontSize
                  ? null
                  : () => state.terminalFontSize = defaultTerminalFontSize,
              child: const Text('Reset'),
            ),
          ]),
          Row(children: [
            IconButton(
              tooltip: 'Smaller',
              onPressed: size <= minTerminalFontSize ? null : () => state.terminalFontSize = size - 1,
              icon: const Icon(Icons.remove),
            ),
            Expanded(
              child: Slider(
                value: size,
                min: minTerminalFontSize,
                max: maxTerminalFontSize,
                divisions: (maxTerminalFontSize - minTerminalFontSize).round(),
                label: size.round().toString(),
                onChanged: (v) => state.terminalFontSize = v,
              ),
            ),
            IconButton(
              tooltip: 'Larger',
              onPressed: size >= maxTerminalFontSize ? null : () => state.terminalFontSize = size + 1,
              icon: const Icon(Icons.add),
            ),
            SizedBox(width: 28, child: Text('${size.round()}', textAlign: TextAlign.end)),
          ]),
          Container(
            width: double.infinity,
            padding: const EdgeInsets.all(8),
            color: const Color(0xFF151827),
            child: Text(
              'user@host:~\$ ls -la',
              maxLines: 1,
              overflow: TextOverflow.clip,
              style: terminalStyle(size).toTextStyle(color: const Color(0xFFE5E5E5)),
              textScaler: TextScaler.noScaling,
            ),
          ),
        ]);
      },
    );
  }
}

/// The terminal itself plus the Copy button shown while text is selected.
/// Fills all the space it is given (integration_test/terminal_layout_test.dart).
class TerminalPane extends StatefulWidget {
  const TerminalPane({
    super.key,
    required this.terminal,
    required this.controller,
    required this.style,
    this.onZoom,
    this.onKey,
    this.onCopy,
    this.autofocus = true,
    this.focusNode,
    this.onRightClick,
    this.onLink,
  });

  final Terminal terminal;
  final TerminalController controller;
  final TerminalStyle style;
  /// Ctrl + = / - / 0: +1, -1, 0 (reset).
  final void Function(int step)? onZoom;

  /// Sees each key before the terminal; return handled to keep it there.
  final KeyEventResult Function(KeyEvent event)? onKey;
  final VoidCallback? onCopy;
  final bool autofocus;
  final FocusNode? focusNode;
  final VoidCallback? onRightClick;

  /// A tap on an http(s) link.
  final void Function(String url)? onLink;

  /// Handles the zoom keys before the terminal sees them.
  KeyEventResult _zoomKey(KeyEvent event) {
    final zoom = onZoom;
    if (zoom == null || !HardwareKeyboard.instance.isControlPressed) return KeyEventResult.ignored;
    final step = switch (event.logicalKey) {
      LogicalKeyboardKey.equal || LogicalKeyboardKey.add || LogicalKeyboardKey.numpadAdd => 1,
      LogicalKeyboardKey.minus || LogicalKeyboardKey.numpadSubtract => -1,
      LogicalKeyboardKey.digit0 || LogicalKeyboardKey.numpad0 => 0,
      _ => null,
    };
    if (step == null) return KeyEventResult.ignored;
    if (event is! KeyUpEvent) zoom(step);
    return KeyEventResult.handled;
  }

  @override
  State<TerminalPane> createState() => TerminalPaneState();
}

/// Selecting past the top or bottom edge scrolls the terminal and keeps
/// extending the selection, so more than one screen can be selected (xterm's
/// own long-press and drag selection stop at the visible page).
class TerminalPaneState extends State<TerminalPane> {
  final _view = GlobalKey<TerminalViewState>();
  final _scroll = ScrollController();

  // Links on screen get a faint highlight; recomputed shortly after output
  // or scrolling, for the visible rows only.
  late Marks _linkMarks = Marks(widget.controller);
  Timer? _linkTimer;
  static const _linkColor = Color(0x402E86DE);

  // Search: every match is marked, the current one more strongly.
  late Marks _hitMarks = Marks(widget.controller);
  late Marks _currentMark = Marks(widget.controller);
  List<TextMatch> _hits = const [];
  int _current = -1;
  static const _hitColor = Color(0x66F1C40F);
  static const _currentColor = Color(0xCCE67E22);
  static const _maxMarked = 2000;

  int get hitCount => _hits.length;
  int get currentHit => _current;

  /// A finger or mouse button is down, and the selection changed since.
  bool _down = false;
  bool _selecting = false;
  Offset _pointer = Offset.zero;
  Timer? _autoScroll;
  int _direction = 0;

  /// The fixed end of the selection once auto-scroll has taken over; null
  /// while xterm's own gesture handling is in charge.
  CellOffset? _base;

  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_selectionChanged);
    widget.terminal.addListener(_scheduleLinks);
    _scroll.addListener(_scheduleLinks);
    _scheduleLinks();
  }

  @override
  void didUpdateWidget(TerminalPane old) {
    super.didUpdateWidget(old);
    if (old.controller != widget.controller) {
      old.controller.removeListener(_selectionChanged);
      widget.controller.addListener(_selectionChanged);
      _linkMarks.clear();
      clearSearch();
      _linkMarks = Marks(widget.controller);
      _hitMarks = Marks(widget.controller);
      _currentMark = Marks(widget.controller);
    }
    if (old.terminal != widget.terminal) {
      old.terminal.removeListener(_scheduleLinks);
      widget.terminal.addListener(_scheduleLinks);
      clearSearch();
      _scheduleLinks();
    }
  }

  @override
  void dispose() {
    widget.controller.removeListener(_selectionChanged);
    widget.terminal.removeListener(_scheduleLinks);
    _linkTimer?.cancel();
    _linkMarks.clear();
    _hitMarks.clear();
    _currentMark.clear();
    _autoScroll?.cancel();
    _scroll.dispose();
    super.dispose();
  }

  // ------------------------------------------------------------ links

  void _scheduleLinks() {
    if (_linkTimer?.isActive ?? false) return;
    _linkTimer = Timer(const Duration(milliseconds: 300), _markLinks);
  }

  /// The buffer rows on screen.
  (int, int)? _visibleRows() {
    final render = _view.currentState?.renderTerminal;
    final size = context.size;
    if (render == null || size == null) return null;
    return (render.getCellOffset(Offset.zero).y, render.getCellOffset(Offset(0, size.height)).y);
  }

  void _markLinks() {
    if (!mounted) return;
    _linkMarks.clear();
    final rows = _visibleRows();
    if (rows == null) return;
    final buffer = widget.terminal.buffer;
    for (final line in logicalLines(BufferGrid(buffer), from: rows.$1, to: rows.$2)) {
      if (!line.text.contains('://')) continue;
      for (final m in findLinks(line)) {
        _linkMarks.add(buffer, m, _linkColor);
      }
    }
  }

  void _tapAt(Offset local) {
    final onLink = widget.onLink;
    final render = _view.currentState?.renderTerminal;
    if (onLink == null || render == null || widget.controller.selection != null) return;
    final cell = render.getCellOffset(local);
    final buffer = widget.terminal.buffer;
    if (cell.y >= buffer.lines.length) return;
    final url = linkAt(BufferGrid(buffer), Cell(cell.y, cell.x));
    if (url != null && isOpenableLink(url)) onLink(url);
  }

  // ------------------------------------------------------------ search

  /// Finds [query] (or errors / IP addresses) in the whole scrollback and
  /// jumps to the newest match. Returns how many there are.
  int search(String query, FindMode mode) {
    clearSearch();
    if (mode == FindMode.text && query.isEmpty) return 0;
    final buffer = widget.terminal.buffer;
    _hits = [for (final line in logicalLines(BufferGrid(buffer))) ...findIn(line, mode, query)];
    final start = math.max(0, _hits.length - _maxMarked);
    for (var i = start; i < _hits.length; i++) {
      _hitMarks.add(buffer, _hits[i], _hitColor);
    }
    if (_hits.isNotEmpty) _show(_hits.length - 1);
    return _hits.length;
  }

  /// Moves to the next (1) or previous (-1) match, wrapping round.
  void step(int delta) {
    if (_hits.isEmpty) return;
    _show((_current + delta) % _hits.length);
  }

  void clearSearch() {
    _hitMarks.clear();
    _currentMark.clear();
    _hits = const [];
    _current = -1;
  }

  void _show(int i) {
    _current = i;
    _currentMark.clear();
    final hit = _hits[i];
    _currentMark.add(widget.terminal.buffer, hit, _currentColor);
    final render = _view.currentState?.renderTerminal;
    if (render == null || !_scroll.hasClients) return;
    final height = context.size?.height ?? 0;
    final position = _scroll.position;
    final target = (hit.start.row * render.lineHeight - height / 2 + render.lineHeight)
        .clamp(position.minScrollExtent, position.maxScrollExtent);
    _scroll.jumpTo(target);
  }

  void _selectionChanged() {
    if (_down && widget.controller.selection != null) _selecting = true;
  }

  // A tap (no drag, short, no selection before it) may open a link. xterm's
  // own onTapUp is never called in xterm 4.0.0, so taps are read here.
  Offset _downAt = Offset.zero;
  DateTime _downTime = DateTime.fromMillisecondsSinceEpoch(0);
  bool _hadSelection = false;
  bool _primary = false;

  void _pointerDown(PointerDownEvent e) {
    _downAt = e.localPosition;
    _downTime = DateTime.now();
    _hadSelection = widget.controller.selection != null;
    _primary = e.buttons == kPrimaryButton;
    _down = true;
    _selecting = false;
    _base = null;
    _pointer = e.localPosition;
  }

  void _pointerMove(PointerMoveEvent e) {
    _pointer = e.localPosition;
    if (!_selecting) return;
    // Once auto-scroll has run, xterm's own handler (which gets this event
    // after us) re-anchors the selection at the old screen position; put our
    // range back once it has.
    if (_base != null) scheduleMicrotask(() => _extendTo(_pointer));
    final height = context.size?.height ?? 0;
    final edge = _edgeZone();
    final dir = _pointer.dy < edge ? -1 : (_pointer.dy > height - edge ? 1 : 0);
    if (dir != _direction) {
      _direction = dir;
      _autoScroll?.cancel();
      _autoScroll = dir == 0 ? null : Timer.periodic(const Duration(milliseconds: 50), (_) => _tick());
    }
  }

  void _pointerUp(PointerEvent e) {
    final tap = e is PointerUpEvent &&
        _primary &&
        !_hadSelection &&
        !_selecting &&
        (e.localPosition - _downAt).distance < kTouchSlop &&
        DateTime.now().difference(_downTime) < const Duration(milliseconds: 500);
    if (tap) _tapAt(e.localPosition);
    _down = false;
    _selecting = false;
    _base = null;
    _direction = 0;
    _autoScroll?.cancel();
    _autoScroll = null;
  }

  double _edgeZone() {
    final render = _view.currentState?.renderTerminal;
    final line = render?.lineHeight ?? 16;
    return (line * 1.5).clamp(24.0, 64.0);
  }

  void _tick() {
    final render = _view.currentState?.renderTerminal;
    if (render == null || !_scroll.hasClients || widget.controller.selection == null) return;
    final position = _scroll.position;
    // Faster right at the edge.
    final height = context.size?.height ?? 0;
    final depth = _direction < 0 ? _pointer.dy : height - _pointer.dy;
    final lines = depth < 8 ? 3 : 1;
    final target = (position.pixels + _direction * lines * render.lineHeight)
        .clamp(position.minScrollExtent, position.maxScrollExtent);
    if (_base == null) {
      // Take over: keep the end of the selection away from the finger fixed.
      final sel = widget.controller.selection!;
      final here = render.getCellOffset(_pointer);
      final toBegin = (here.y - sel.begin.y).abs() * 1000 + (here.x - sel.begin.x).abs();
      final toEnd = (here.y - sel.end.y).abs() * 1000 + (here.x - sel.end.x).abs();
      _base = toBegin >= toEnd ? sel.begin : sel.end;
    }
    if (target != position.pixels) _scroll.jumpTo(target);
    _extendTo(_pointer);
  }

  /// Selects from [_base] to the cell under [local].
  void _extendTo(Offset local) {
    final render = _view.currentState?.renderTerminal;
    final base = _base;
    if (render == null || base == null) return;
    var extent = render.getCellOffset(local);
    // Include the cell under the finger, as xterm does when dragging forward.
    if (extent.y > base.y || (extent.y == base.y && extent.x >= base.x)) {
      extent = CellOffset(extent.x + 1, extent.y);
    }
    final buffer = widget.terminal.buffer;
    widget.controller.setSelection(
      buffer.createAnchorFromOffset(base),
      buffer.createAnchorFromOffset(extent),
      mode: SelectionMode.line,
    );
  }

  @override
  Widget build(BuildContext context) {
    final terminal = widget.terminal;
    final controller = widget.controller;
    final onRightClick = widget.onRightClick;
    final onKey = widget.onKey;
    final onCopy = widget.onCopy;
    // StackFit.expand: the Stack takes the full size it is offered. With the
    // default (loose) fit it sized itself to its one unpositioned child, an
    // empty 0x0 placeholder, so on Windows the terminal got zero width and
    // drew a single centred column.
    return Stack(fit: StackFit.expand, children: [
      Listener(
        onPointerDown: _pointerDown,
        onPointerMove: _pointerMove,
        onPointerUp: _pointerUp,
        onPointerCancel: _pointerUp,
        child: TerminalView(
          terminal,
          key: _view,
          controller: controller,
          scrollController: _scroll,
          autofocus: widget.autofocus,
          focusNode: widget.focusNode,
          onSecondaryTapDown: onRightClick == null ? null : (_, __) => onRightClick(),
          backgroundOpacity: 0,
          theme: TerminalThemes.defaultTheme,
          textStyle: widget.style,
          // The size setting is the only scale, whatever the OS text size is.
          textScaler: TextScaler.noScaling,
          // Windows: xterm's text-input client can't attach to the window
          // ("view ID is null"), so typed characters never arrived and only
          // keys like Enter worked. Read characters from key events instead.
          hardwareKeyboardOnly: Platform.isWindows,
          onKeyEvent: (_, event) {
            final r = widget._zoomKey(event);
            if (r != KeyEventResult.ignored) return r;
            return onKey?.call(event) ?? KeyEventResult.ignored;
          },
        ),
      ),
      // Long-press (or drag) selects text; then offer Copy.
      Positioned(
        top: 8,
        right: 8,
        child: ListenableBuilder(
          listenable: controller,
          builder: (context, _) => controller.selection == null
              ? const SizedBox.shrink()
              : Row(mainAxisSize: MainAxisSize.min, children: [
                  FilledButton.tonalIcon(
                    onPressed: onCopy,
                    icon: const Icon(Icons.copy, size: 18),
                    label: const Text('Copy'),
                  ),
                  const SizedBox(width: 4),
                  IconButton.filledTonal(
                    tooltip: 'Clear selection',
                    onPressed: controller.clearSelection,
                    icon: const Icon(Icons.close, size: 18),
                  ),
                ]),
        ),
      ),
    ]);
  }
}
