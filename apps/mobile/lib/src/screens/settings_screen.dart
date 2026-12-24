import 'package:flutter/material.dart';

import '../app_state.dart';
import '../native.dart';
import '../version.dart';
import 'sync_screen.dart';
import 'terminal_screen.dart' show TextSizeControl;

class SettingsScreen extends StatelessWidget {
  const SettingsScreen({super.key, required this.state});
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final keybars = state.core.builtinKeybars();
    return ListenableBuilder(listenable: state, builder: (context, _) => ListView(children: [
      const Padding(
        padding: EdgeInsets.all(24),
        child: Text('Settings', style: TextStyle(fontSize: 30, fontWeight: FontWeight.bold)),
      ),
      SyncCard(state: state),
      CertificateCard(state: state),
      Card(
        child: ListTile(
          leading: const Icon(Icons.keyboard),
          title: const Text('Default key bar'),
          trailing: DropdownButton<String>(
            value: state.keybarProfileId,
            items: [for (final k in keybars) DropdownMenuItem(value: k.id, child: Text(k.name))],
            onChanged: (v) {
              if (v != null) {
                state.keybarProfileId = v;
              }
            },
          ),
        ),
      ),
      Card(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 8, 12),
          child: TextSizeControl(state: state),
        ),
      ),
      Card(
        child: SwitchListTile(
          secondary: const Icon(Icons.bolt),
          title: const Text('Run suggestions straight away'),
          subtitle: const Text('Tapping an autocomplete suggestion sends it with Enter. '
              'Off: it is typed, and you press Enter yourself.'),
          value: state.runSuggestionsImmediately,
          onChanged: (v) => state.runSuggestionsImmediately = v,
        ),
      ),
      Card(
        child: ListTile(
          leading: const Icon(Icons.password),
          title: const Text('Set a new master password'),
          subtitle: const Text('Also if you\'ve forgotten it: this device is unlocked, so it can give the vault a new key and password'),
          onTap: () => setNewMasterPassword(context, state),
        ),
      ),
      Card(
        child: ListTile(
          leading: const Icon(Icons.receipt_long),
          title: const Text('Audit log'),
          subtitle: const Text('Connections, typed credentials and host key decisions (no secret values)'),
          onTap: () async {
            final log = await state.core.exportAuditJsonl();
            if (!context.mounted) return;
            showModalBottomSheet(
              context: context,
              isScrollControlled: true,
              builder: (_) => DraggableScrollableSheet(
                expand: false,
                builder: (_, c) => SingleChildScrollView(
                  controller: c,
                  padding: const EdgeInsets.all(16),
                  child: SelectableText(log.isEmpty ? 'No events yet.' : log,
                      style: const TextStyle(fontFamily: 'monospace', fontSize: 11)),
                ),
              ),
            );
          },
        ),
      ),
      Card(
        child: ListTile(
          leading: const Icon(Icons.lock),
          title: const Text('Lock vault now'),
          onTap: state.lock,
        ),
      ),
      const Padding(
        padding: EdgeInsets.all(24),
        child: Text('MyTerm $appVersion', style: TextStyle(color: Colors.white54)),
      ),
    ]));
  }
}

/// A new master password without the old one: the vault is unlocked here,
/// so after a biometric check it gets a new key under the new password.
/// Other devices join again with it (like after revoking a device).
Future<void> setNewMasterPassword(BuildContext context, AppState state) async {
  final pw = TextEditingController(), again = TextEditingController();
  String? error;
  final go = await showDialog<bool>(
    context: context,
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, setState) => AlertDialog(
        title: const Text('Set a new master password'),
        content: SingleChildScrollView(
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Text(
              'Your vault gets a new key, protected by the new password. '
              '${state.sync.configured ? 'The sync server moves to it, and each of your other devices (and myterm on Linux) asks you to join again with the new password. ' : ''}'
              'The old password stops working everywhere.',
            ),
            TextField(controller: pw, obscureText: true, autocorrect: false, enableSuggestions: false, decoration: const InputDecoration(labelText: 'New master password')),
            TextField(
              controller: again,
              obscureText: true,
              autocorrect: false,
              enableSuggestions: false,
              decoration: InputDecoration(labelText: 'Again', errorText: error),
            ),
            const SizedBox(height: 8),
            const Text('At least 12 characters. Keep it in your password manager: it can\'t be recovered.', style: TextStyle(fontSize: 12)),
          ]),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
          FilledButton(
            onPressed: () {
              if (pw.text.characters.length < 12) {
                setState(() => error = 'Use at least 12 characters');
              } else if (pw.text != again.text) {
                setState(() => error = "The passwords don't match");
              } else {
                Navigator.pop(ctx, true);
              }
            },
            child: const Text('Set password'),
          ),
        ],
      ),
    ),
  );
  final password = pw.text;
  pw.dispose();
  again.dispose();
  if (go != true || !context.mounted) return;
  final messenger = ScaffoldMessenger.of(context);
  if (!await Native.confirmUser('Set a new master password')) {
    messenger.showSnackBar(const SnackBar(content: Text('Not changed.')));
    return;
  }
  messenger.showSnackBar(const SnackBar(content: Text('Setting the new password…')));
  try {
    await state.sync.setNewMasterPassword(password);
    messenger.showSnackBar(const SnackBar(
      duration: Duration(seconds: 8),
      content: Text('Done. Use the new master password from now on; your other devices ask for it once.'),
    ));
  } catch (e) {
    messenger.showSnackBar(SnackBar(content: Text('Not changed: $e')));
  }
}
