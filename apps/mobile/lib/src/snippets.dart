import 'package:flutter/material.dart';

import 'app_state.dart';
import 'rust/api.dart';

/// A snippet to save (fingerprint and params are filled in by the core).
SnippetDto newSnippet({
  required String id,
  required String name,
  required String body,
  String folder = '',
  List<String> hostIds = const [],
  bool onConnect = false,
}) =>
    SnippetDto(
      id: id,
      name: name,
      body: body,
      params: const [],
      folder: folder,
      hostIds: hostIds,
      onConnect: onConnect,
      fingerprint: '',
    );

/// What this device decided about running a snippet by itself on connect.
enum OnConnectChoice { skip, once, always }

/// Run-on-connect snippets sync to every device, so each device asks before
/// running one it hasn't approved, and asks again whenever its text changes:
/// a synced edit can't make another device type something new unasked.
/// Approvals are kept per device (not synced) as snippet id -> fingerprint
/// of the approved text.
class OnConnectApprovals {
  OnConnectApprovals(this.state);
  final AppState state;

  Map<String, dynamic> get _map =>
      (state.meta['onConnectApproved'] ??= <String, dynamic>{}) as Map<String, dynamic>;

  bool approved(SnippetDto s) => _map[s.id] == s.fingerprint;

  Future<void> approve(SnippetDto s) async {
    _map[s.id] = s.fingerprint;
    await state.writeMeta();
  }

  Future<void> forget(String snippetId) async {
    if (_map.remove(snippetId) != null) await state.writeMeta();
  }
}

/// Shows a run-on-connect snippet before it runs for the first time (or after
/// it changed) on this device.
Future<OnConnectChoice> askOnConnect(BuildContext context, SnippetDto s, String hostLabel) async =>
    await showDialog<OnConnectChoice>(
      context: context,
      barrierDismissible: false,
      builder: (ctx) => AlertDialog(
        title: Text('Run on connect to $hostLabel?'),
        content: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          Text(s.name.isEmpty ? 'This snippet' : s.name, style: const TextStyle(fontWeight: FontWeight.bold)),
          const SizedBox(height: 8),
          Container(
            width: double.infinity,
            padding: const EdgeInsets.all(8),
            color: Theme.of(ctx).colorScheme.surfaceContainerHighest,
            child: SelectableText(s.body, style: const TextStyle(fontFamily: 'monospace')),
          ),
          const SizedBox(height: 8),
          const Text('It is set to run by itself when you connect. This device hasn\'t run this text before.'),
        ]),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, OnConnectChoice.skip), child: const Text('Skip')),
          TextButton(onPressed: () => Navigator.pop(ctx, OnConnectChoice.once), child: const Text('Run once')),
          FilledButton(onPressed: () => Navigator.pop(ctx, OnConnectChoice.always), child: const Text('Always on this device')),
        ],
      ),
    ) ??
    OnConnectChoice.skip;
