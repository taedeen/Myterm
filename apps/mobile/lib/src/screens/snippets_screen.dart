import 'package:flutter/material.dart';

import '../app_state.dart';
import '../rust/api.dart';
import '../snippets.dart';

/// The snippet library: snippets grouped by folder, each for every host or
/// for chosen hosts, optionally run when a session to those hosts connects.
class SnippetsScreen extends StatefulWidget {
  const SnippetsScreen({super.key, required this.state});
  final AppState state;

  @override
  State<SnippetsScreen> createState() => _SnippetsScreenState();
}

class _SnippetsScreenState extends State<SnippetsScreen> {
  final _filter = TextEditingController();

  MyTerm get core => widget.state.core;

  Future<void> _edit([SnippetDto? existing]) async {
    final result = await Navigator.of(context).push<_EditResult>(
      MaterialPageRoute(
        builder: (_) => _SnippetEditor(
          state: widget.state,
          snippet: existing,
          folders: core.listSnippets().map((s) => s.folder).where((f) => f.isNotEmpty).toSet().toList()..sort(),
        ),
      ),
    );
    if (result == null) return;
    if (result.delete && existing != null) {
      await core.deleteSnippet(snippetId: existing.id);
      await OnConnectApprovals(widget.state).forget(existing.id);
    } else if (result.snippet != null) {
      await core.upsertSnippet(snippet: result.snippet!);
    }
    await widget.state.save();
    if (mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final q = _filter.text.trim().toLowerCase();
    final hosts = {for (final h in core.listHosts()) h.id: h.label.isEmpty ? h.address : h.label};
    final snippets = core
        .listSnippets()
        .where((s) => q.isEmpty || '${s.folder} ${s.name} ${s.body}'.toLowerCase().contains(q))
        .toList();
    final byFolder = <String, List<SnippetDto>>{};
    for (final s in snippets) {
      byFolder.putIfAbsent(s.folder, () => []).add(s);
    }
    return Scaffold(
      appBar: AppBar(title: const Text('Snippets')),
      floatingActionButton: FloatingActionButton(onPressed: () => _edit(), child: const Icon(Icons.add)),
      body: ListView(padding: const EdgeInsets.only(bottom: 80), children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
          child: TextField(
            controller: _filter,
            decoration: const InputDecoration(prefixIcon: Icon(Icons.search), hintText: 'Find a snippet', isDense: true),
            onChanged: (_) => setState(() {}),
          ),
        ),
        if (snippets.isEmpty)
          const Padding(
            padding: EdgeInsets.all(24),
            child: Text('No snippets yet. Add commands you run often; they show up as suggestions while you type.'),
          ),
        for (final folder in byFolder.keys)
          ExpansionTile(
            key: PageStorageKey('folder:$folder'),
            initiallyExpanded: true,
            leading: Icon(folder.isEmpty ? Icons.data_object : Icons.folder_outlined),
            title: Text(folder.isEmpty ? 'Unfiled' : folder),
            subtitle: Text('${byFolder[folder]!.length}'),
            children: [
              for (final s in byFolder[folder]!)
                ListTile(
                  title: Text(s.name.isEmpty ? s.body : s.name),
                  subtitle: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Text(s.body, maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontFamily: 'monospace')),
                    if (s.hostIds.isNotEmpty || s.onConnect)
                      Wrap(spacing: 4, runSpacing: 2, children: [
                        if (s.onConnect) const _Tag(icon: Icons.play_circle_outline, text: 'on connect'),
                        for (final h in s.hostIds) _Tag(icon: Icons.dns_outlined, text: hosts[h] ?? 'removed host'),
                      ]),
                  ]),
                  onTap: () => _edit(s),
                ),
            ],
          ),
      ]),
    );
  }
}

class _Tag extends StatelessWidget {
  const _Tag({required this.icon, required this.text});
  final IconData icon;
  final String text;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: 4),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Icon(icon, size: 14),
          const SizedBox(width: 2),
          Text(text, style: Theme.of(context).textTheme.labelSmall),
        ]),
      );
}

class _EditResult {
  _EditResult.save(this.snippet) : delete = false;
  _EditResult.delete()
      : snippet = null,
        delete = true;
  final SnippetDto? snippet;
  final bool delete;
}

class _SnippetEditor extends StatefulWidget {
  const _SnippetEditor({required this.state, required this.snippet, required this.folders});
  final AppState state;
  final SnippetDto? snippet;
  final List<String> folders;

  @override
  State<_SnippetEditor> createState() => _SnippetEditorState();
}

class _SnippetEditorState extends State<_SnippetEditor> {
  late final _name = TextEditingController(text: widget.snippet?.name ?? '');
  late final _body = TextEditingController(text: widget.snippet?.body ?? '');
  late final _folder = TextEditingController(text: widget.snippet?.folder ?? '');
  late final Set<String> _hosts = {...?widget.snippet?.hostIds};
  late bool _onConnect = widget.snippet?.onConnect ?? false;

  bool get _hasParams => RegExp(r'\{\{\s*[\w.-]+\s*\}\}').hasMatch(_body.text);

  void _save() {
    if (_body.text.trim().isEmpty) return;
    Navigator.pop(
      context,
      _EditResult.save(newSnippet(
        id: widget.snippet?.id ?? AppState.newId(),
        name: _name.text.trim(),
        body: _body.text,
        folder: _folder.text.trim(),
        hostIds: _hosts.toList(),
        onConnect: _onConnect && !_hasParams,
      )),
    );
  }

  @override
  Widget build(BuildContext context) {
    final hosts = widget.state.core.listHosts();
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.snippet == null ? 'New snippet' : 'Edit snippet'),
        actions: [
          if (widget.snippet != null)
            IconButton(
              tooltip: 'Delete',
              icon: const Icon(Icons.delete_outline),
              onPressed: () => Navigator.pop(context, _EditResult.delete()),
            ),
          TextButton(onPressed: _save, child: const Text('Save')),
        ],
      ),
      body: ListView(padding: const EdgeInsets.all(16), children: [
        TextField(controller: _name, decoration: const InputDecoration(labelText: 'Name')),
        const SizedBox(height: 8),
        TextField(
          controller: _body,
          decoration: const InputDecoration(labelText: 'Command', helperText: 'Use {{name}} for values asked at run time'),
          style: const TextStyle(fontFamily: 'monospace'),
          minLines: 2,
          maxLines: 8,
          onChanged: (_) => setState(() {}),
        ),
        const SizedBox(height: 8),
        TextField(
          controller: _folder,
          decoration: InputDecoration(
            labelText: 'Folder',
            helperText: 'Optional. Use / for folders inside folders, e.g. docker/logs',
            suffixIcon: widget.folders.isEmpty
                ? null
                : PopupMenuButton<String>(
                    tooltip: 'Existing folders',
                    icon: const Icon(Icons.arrow_drop_down),
                    onSelected: (f) => setState(() => _folder.text = f),
                    itemBuilder: (_) => [for (final f in widget.folders) PopupMenuItem(value: f, child: Text(f))],
                  ),
          ),
        ),
        const SizedBox(height: 16),
        Text('Hosts', style: Theme.of(context).textTheme.titleSmall),
        Text(_hosts.isEmpty ? 'Offered on every host' : 'Offered only on the hosts picked',
            style: Theme.of(context).textTheme.bodySmall),
        const SizedBox(height: 4),
        Wrap(spacing: 6, runSpacing: 4, children: [
          for (final h in hosts)
            FilterChip(
              label: Text(h.label.isEmpty ? h.address : h.label),
              selected: _hosts.contains(h.id),
              onSelected: (on) => setState(() => on ? _hosts.add(h.id) : _hosts.remove(h.id)),
            ),
        ]),
        const SizedBox(height: 8),
        SwitchListTile(
          contentPadding: EdgeInsets.zero,
          title: const Text('Run on connect'),
          subtitle: Text(_hasParams
              ? 'Not for snippets with {{values}}'
              : 'Runs when a new tab to ${_hosts.isEmpty ? 'any host' : 'these hosts'} connects. Each device asks '
                  'before running it the first time and after it changes. Not on reconnects, and not on '
                  '"Keep session running" hosts.'),
          value: _onConnect && !_hasParams,
          onChanged: _hasParams ? null : (v) => setState(() => _onConnect = v),
        ),
      ]),
    );
  }
}
