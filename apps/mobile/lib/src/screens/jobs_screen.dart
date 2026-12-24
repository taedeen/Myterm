import 'package:flutter/material.dart';

import '../app_state.dart';
import '../jobs.dart';
import '../native.dart';
import '../rust/api.dart';
import '../sync_service.dart';

/// Scheduled jobs: commands a runner (`myterm runner` on an always-on Linux
/// machine) runs on hosts at a time or on a repeat. Jobs are made and
/// approved here; they run on the runner, never on the phone.
class JobsScreen extends StatefulWidget {
  const JobsScreen({super.key, required this.state});
  final AppState state;

  @override
  State<JobsScreen> createState() => _JobsScreenState();
}

/// Device names from the sync server, shared by the jobs screens.
class _Devices {
  static List<SyncDevice>? cached;

  static Future<List<SyncDevice>> load(AppState state, {bool fresh = false}) async {
    if (cached != null && !fresh) return cached!;
    if (!state.sync.configured) return cached = [];
    try {
      return cached = await state.sync.devices();
    } catch (_) {
      return cached ?? [];
    }
  }

  static String name(String id) {
    for (final d in cached ?? const <SyncDevice>[]) {
      if (d.id == id) return d.name.isEmpty ? id.substring(0, 8) : d.name;
    }
    return id.length > 8 ? id.substring(0, 8) : id;
  }
}

Color stateColor(BuildContext context, JobState s) => switch (s.state) {
      'approved' => s.endsSoon(DateTime.now()) ? Colors.amber.shade700 : Colors.green.shade700,
      'needs_approval' || 'approval_expired' => Colors.orange.shade800,
      'cant_run' => Theme.of(context).colorScheme.error,
      _ => Theme.of(context).colorScheme.outline,
    };

class _JobsScreenState extends State<JobsScreen> {
  MyTerm get core => widget.state.core;
  bool _syncing = false;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  Future<void> _refresh() async {
    setState(() => _syncing = true);
    await _Devices.load(widget.state, fresh: true);
    try {
      await widget.state.sync.syncNow();
    } catch (_) {}
    if (mounted) setState(() => _syncing = false);
  }

  Future<void> _open(JobDto job) async {
    await Navigator.of(context).push(MaterialPageRoute(builder: (_) => JobDetailScreen(state: widget.state, jobId: job.id)));
    if (mounted) setState(() {});
  }

  Future<void> _add() async {
    final saved = await Navigator.of(context).push<JobDto>(MaterialPageRoute(builder: (_) => JobEditor(state: widget.state)));
    if (saved != null && mounted) _open(saved);
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.state,
      builder: (context, _) {
        final jobs = core.listJobs();
        return Scaffold(
          appBar: AppBar(
            title: const Text('Scheduled jobs'),
            actions: [
              if (Native.approvalSupported)
                IconButton(
                  tooltip: 'Approval key',
                  icon: const Icon(Icons.key),
                  onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => ApprovalKeyScreen(state: widget.state))),
                ),
              IconButton(
                tooltip: 'Sync now',
                icon: _syncing ? const SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.sync),
                onPressed: _syncing ? null : _refresh,
              ),
            ],
          ),
          floatingActionButton: FloatingActionButton.extended(onPressed: _add, icon: const Icon(Icons.add), label: const Text('New job')),
          body: RefreshIndicator(
            onRefresh: _refresh,
            child: jobs.isEmpty
                ? ListView(padding: const EdgeInsets.all(24), children: const [
                    Icon(Icons.schedule, size: 48),
                    SizedBox(height: 12),
                    Text(
                      'Run a command or snippet on hosts at a set time or on a repeat, with no terminal open.\n\n'
                      'Jobs run on a runner: an always-on Linux machine with the myterm command line, set up with '
                      '"myterm runner join" and "myterm runner start". Nothing runs until you approve it, here or on the runner.',
                      textAlign: TextAlign.center,
                    ),
                  ])
                : ListView(padding: const EdgeInsets.only(bottom: 88), children: [
                    for (final j in jobs) _tile(j),
                  ]),
          ),
        );
      },
    );
  }

  Widget _tile(JobDto j) {
    final st = JobState.parse(core.jobStatus(jobId: j.id));
    final runs = parseRuns(core.listJobRuns(jobId: j.id).map((r) => r.data));
    final last = runs.isEmpty ? null : runs.first;
    final next = j.nextRun > BigInt.zero ? DateTime.fromMillisecondsSinceEpoch(j.nextRun.toInt() * 1000) : null;
    return ListTile(
      leading: Icon(
        !j.enabled ? Icons.pause_circle_outline : (last == null ? Icons.schedule : (last.ok ? Icons.check_circle : Icons.error)),
        color: !j.enabled || last == null ? null : (last.ok ? Colors.green.shade700 : Theme.of(context).colorScheme.error),
      ),
      title: Text(j.name),
      subtitle: Text(
        [
          describeSchedule(j.schedule),
          'on ${_Devices.name(j.runner)}',
          if (!j.enabled) 'disabled' else if (next != null) 'next ${formatLocal(next)}',
        ].join(' · '),
      ),
      trailing: Chip(
        label: Text(st.approved && st.endsSoon(DateTime.now()) ? 'Ends soon' : st.label, style: const TextStyle(fontSize: 12)),
        side: BorderSide(color: stateColor(context, st)),
        visualDensity: VisualDensity.compact,
      ),
      onTap: () => _open(j),
    );
  }
}

// ------------------------------------------------------------ detail

class JobDetailScreen extends StatefulWidget {
  const JobDetailScreen({super.key, required this.state, required this.jobId});
  final AppState state;
  final String jobId;

  @override
  State<JobDetailScreen> createState() => _JobDetailScreenState();
}

class _JobDetailScreenState extends State<JobDetailScreen> {
  MyTerm get core => widget.state.core;
  bool _busy = false;

  JobDto? get _job {
    for (final j in core.listJobs()) {
      if (j.id == widget.jobId) return j;
    }
    return null;
  }

  void _say(String text) => ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(text)));

  Future<void> _save(Future<void> Function() change, String done) async {
    setState(() => _busy = true);
    try {
      await change();
      await widget.state.save();
      _say(done);
    } catch (e) {
      _say('$e');
    }
    if (mounted) setState(() => _busy = false);
  }

  Future<void> _approve(JobDto job, JobPlanDto plan) async {
    final key = await Native.approvalKey();
    if (!mounted) return;
    if (key == null) {
      final go = await showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('No approval key yet'),
          content: const Text('Approving needs this phone\'s approval key, trusted on the runner. Set it up now?'),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Not now')),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Set up')),
          ],
        ),
      );
      if (go == true && mounted) {
        await Navigator.of(context).push(MaterialPageRoute(builder: (_) => ApprovalKeyScreen(state: widget.state)));
      }
      return;
    }
    final choices = approvalChoices(plan.repeating);
    var length = choices[1]; // 24 h one-off, 30 days repeating
    final runner = _Devices.name(job.runner);
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setD) => AlertDialog(
          title: Text('Approve "${job.name}"?'),
          content: SingleChildScrollView(
            child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
              const Text('Runs:', style: TextStyle(fontWeight: FontWeight.w600)),
              Container(
                width: double.infinity,
                margin: const EdgeInsets.symmetric(vertical: 4),
                padding: const EdgeInsets.all(8),
                color: Theme.of(ctx).colorScheme.surfaceContainerHighest,
                child: Text(plan.command, style: const TextStyle(fontFamily: 'monospace')),
              ),
              Text('${describeSchedule(job.schedule)}, on $runner, on ${plan.hosts.length} host${plan.hosts.length == 1 ? '' : 's'}:'),
              for (final h in plan.hosts)
                Padding(
                  padding: const EdgeInsets.only(left: 8, top: 2),
                  child: Text('${h.label}  ${h.route}', style: const TextStyle(fontFamily: 'monospace', fontSize: 12)),
                ),
              const SizedBox(height: 12),
              Text('Approved for:', style: Theme.of(ctx).textTheme.titleSmall),
              Wrap(spacing: 6, children: [
                for (final d in choices)
                  ChoiceChip(label: Text(durationLabel(d)), selected: d == length, onSelected: (_) => setD(() => length = d)),
              ]),
              const SizedBox(height: 8),
              Text(
                'Until ${formatLocal(DateTime.now().add(length))}. Changing the command, schedule, runner or hosts needs a new approval.',
                style: Theme.of(ctx).textTheme.bodySmall,
              ),
            ]),
          ),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Approve')),
          ],
        ),
      ),
    );
    if (ok != true || !mounted) return;
    final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    try {
      final req = core.prepareJobApproval(jobId: job.id, approvedAt: now, expiresAt: now + length.inSeconds);
      if (!payloadMatches(req.payload, plan.core, {for (final h in plan.hosts) h.id: h.route})) {
        _say('The job changed while you were looking at it (a sync came in). Check it again, then approve.');
        return;
      }
      final sig = await Native.signApproval(req.message, title: 'Approve "${job.name}"', subtitle: 'On $runner, ${plan.hosts.length} hosts, for ${durationLabel(length)}');
      if (sig.isEmpty) return;
      await _save(() => core.recordJobApproval(payload: req.payload, signature: sig), 'Approved. The runner picks it up at its next sync (within a minute or two).');
    } on ApprovalKeyInvalidated catch (e) {
      _say(e.message);
    } catch (e) {
      _say('$e');
    }
  }

  Future<void> _delete(JobDto job) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('Delete "${job.name}"?'),
        content: const Text('The job and its run history are removed from every device.'),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Delete')),
        ],
      ),
    );
    if (ok != true) return;
    await core.deleteJob(jobId: job.id);
    await widget.state.save();
    if (mounted) Navigator.pop(context);
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.state,
      builder: (context, _) {
        final job = _job;
        if (job == null) return Scaffold(appBar: AppBar(), body: const Center(child: Text('This job was deleted.')));
        JobPlanDto? plan;
        String? planError;
        try {
          plan = core.planJob(job: job);
        } catch (e) {
          planError = '$e';
        }
        final st = JobState.parse(core.jobStatus(jobId: job.id));
        final runs = parseRuns(core.listJobRuns(jobId: job.id).map((r) => r.data));
        final next = job.nextRun > BigInt.zero ? DateTime.fromMillisecondsSinceEpoch(job.nextRun.toInt() * 1000) : null;
        final mono = const TextStyle(fontFamily: 'monospace');
        return Scaffold(
          appBar: AppBar(
            title: Text(job.name),
            actions: [
              IconButton(
                tooltip: 'Edit',
                icon: const Icon(Icons.edit),
                onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => JobEditor(state: widget.state, job: job))),
              ),
              IconButton(tooltip: 'Delete', icon: const Icon(Icons.delete_outline), onPressed: () => _delete(job)),
            ],
          ),
          body: ListView(padding: const EdgeInsets.all(16), children: [
            Card(
              color: stateColor(context, st).withValues(alpha: 0.12),
              child: ListTile(
                leading: Icon(st.approved ? Icons.verified : Icons.gpp_maybe, color: stateColor(context, st)),
                title: Text(st.approved ? 'Approved until ${formatLocal(st.until ?? DateTime.now())}' : st.label),
                subtitle: Text(st.approved
                    ? [
                        'By ${st.by}.',
                        if (st.endsSoon(DateTime.now(), within: const Duration(days: 30))) 'Ends soon: approve again to renew it.',
                      ].join(' ')
                    : (st.detail.isEmpty ? 'The runner reports here after its next sync.' : st.detail)),
              ),
            ),
            if (plan != null)
              Wrap(spacing: 8, runSpacing: 8, children: [
                if (Native.approvalSupported)
                  FilledButton.icon(
                    onPressed: _busy ? null : () => _approve(job, plan!),
                    icon: const Icon(Icons.fingerprint),
                    label: Text(st.approved ? 'Renew approval' : 'Approve'),
                  ),
                if (st.approved)
                  OutlinedButton(
                    onPressed: _busy ? null : () => _save(() => core.withdrawJobApproval(jobId: job.id), 'Approval withdrawn: the runner stops running it.'),
                    child: const Text('Withdraw approval'),
                  ),
                OutlinedButton.icon(
                  onPressed: _busy || !job.enabled ? null : () => _save(() => core.requestJobRun(jobId: job.id), 'Asked the runner to run it now (if approved).'),
                  icon: const Icon(Icons.play_arrow),
                  label: const Text('Run now'),
                ),
              ]),
            if (!Native.approvalSupported && !st.approved)
              const Padding(
                padding: EdgeInsets.only(top: 8),
                child: Text('Approve it on your phone, or on the runner with: myterm runner approve'),
              ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Enabled'),
              subtitle: Text(job.enabled ? (next == null ? 'No run scheduled' : 'Next run ${formatLocal(next)}') : "Paused: it won't run"),
              value: job.enabled,
              onChanged: _busy
                  ? null
                  : (v) => _save(
                        () => core.upsertJob(job: _copy(job, enabled: v)),
                        v ? 'Enabled.' : 'Disabled.',
                      ),
            ),
            const Divider(),
            Text('Schedule', style: Theme.of(context).textTheme.titleSmall),
            Text(describeSchedule(job.schedule)),
            const SizedBox(height: 8),
            Text('Runner', style: Theme.of(context).textTheme.titleSmall),
            Text(_Devices.name(job.runner)),
            const SizedBox(height: 8),
            Text('Command', style: Theme.of(context).textTheme.titleSmall),
            Text(plan?.command ?? job.command, style: mono),
            const SizedBox(height: 8),
            Text('Hosts', style: Theme.of(context).textTheme.titleSmall),
            if (planError != null) Text(planError, style: TextStyle(color: Theme.of(context).colorScheme.error)),
            for (final h in plan?.hosts ?? const <JobPlanHostDto>[])
              Text('${h.label}  ${h.route}${h.certificate ? '' : '  ⚠ no certificate sign-in: fails on a runner'}', style: mono.copyWith(fontSize: 12)),
            const Divider(),
            Text('Runs', style: Theme.of(context).textTheme.titleSmall),
            if (runs.isEmpty) const Padding(padding: EdgeInsets.symmetric(vertical: 8), child: Text('No runs yet.')),
            for (final r in runs)
              ExpansionTile(
                tilePadding: EdgeInsets.zero,
                leading: Icon(r.ok ? Icons.check_circle : Icons.error, color: r.ok ? Colors.green.shade700 : Theme.of(context).colorScheme.error),
                title: Text('${formatLocal(r.started)}  ${r.label}'),
                subtitle: r.reason.isEmpty ? null : Text(r.reason),
                children: [
                  for (final h in r.hosts)
                    Container(
                      width: double.infinity,
                      margin: const EdgeInsets.only(bottom: 8),
                      padding: const EdgeInsets.all(8),
                      color: Theme.of(context).colorScheme.surfaceContainerHighest,
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text('${h.host}: ${h.error ?? 'exit ${h.code ?? '?'}'}', style: TextStyle(fontWeight: FontWeight.w600, color: h.ok ? null : Theme.of(context).colorScheme.error)),
                        if (h.output.isNotEmpty) SelectableText(h.output.trimRight(), style: mono.copyWith(fontSize: 12)),
                      ]),
                    ),
                ],
              ),
          ]),
        );
      },
    );
  }
}

JobDto _copy(JobDto j, {bool? enabled}) => JobDto(
      id: j.id,
      name: j.name,
      command: j.command,
      snippetId: j.snippetId,
      hostIds: j.hostIds,
      tags: j.tags,
      schedule: j.schedule,
      runner: j.runner,
      parallel: j.parallel,
      timeoutS: j.timeoutS,
      maxHosts: j.maxHosts,
      enabled: enabled ?? j.enabled,
      notify: j.notify,
      nextRun: j.nextRun,
      runNow: j.runNow,
    );

// ------------------------------------------------------------ editor

class JobEditor extends StatefulWidget {
  const JobEditor({super.key, required this.state, this.job});
  final AppState state;
  final JobDto? job;

  @override
  State<JobEditor> createState() => _JobEditorState();
}

class _JobEditorState extends State<JobEditor> {
  MyTerm get core => widget.state.core;
  late final _name = TextEditingController(text: widget.job?.name ?? '');
  late final _command = TextEditingController(text: widget.job?.command ?? '');
  late final _tz = TextEditingController(text: 'UTC');
  late String _snippet = widget.job?.snippetId ?? '';
  late final Set<String> _hosts = {...?widget.job?.hostIds};
  late final Set<String> _tags = {...?widget.job?.tags};
  late String _runner = widget.job?.runner ?? '';
  late String _notify = widget.job?.notify ?? 'failures';
  Repeat _repeat = Repeat.weekly;
  DateTime _at = DateTime.now().add(const Duration(hours: 1));
  TimeOfDay _time = const TimeOfDay(hour: 3, minute: 0);
  int _weekday = 0, _day = 1;

  /// A schedule the editor didn't build (from `myterm jobs add --cron`):
  /// kept as it is unless changed here.
  String? _custom;
  List<SyncDevice> _devices = _Devices.cached ?? [];

  @override
  void initState() {
    super.initState();
    final p = widget.job == null ? null : parseSchedule(widget.job!.schedule);
    if (widget.job != null && p == null) _custom = widget.job!.schedule;
    if (p != null) {
      _repeat = p.repeat;
      if (p.at != null) _at = p.at!;
      _time = TimeOfDay(hour: p.hour, minute: p.minute);
      _weekday = p.weekday;
      _day = p.day.clamp(1, 28);
      _tz.text = p.tz;
    } else if (widget.job == null) {
      Native.timeZone().then((tz) {
        if (tz != null && mounted) setState(() => _tz.text = tz);
      });
    }
    _Devices.load(widget.state, fresh: true).then((d) {
      if (!mounted) return;
      setState(() {
        _devices = d;
        if (_runner.isEmpty) {
          final likely = d.where((x) => x.name.toLowerCase().contains('runner')).toList();
          if (likely.length == 1) _runner = likely.single.id;
        }
      });
    });
  }

  @override
  void dispose() {
    _name.dispose();
    _command.dispose();
    _tz.dispose();
    super.dispose();
  }

  String _schedule() {
    if (_custom != null) return _custom!;
    return buildSchedule(_repeat, at: _at, hour: _time.hour, minute: _time.minute, weekday: _weekday, day: _day, tz: _tz.text.trim().isEmpty ? 'UTC' : _tz.text.trim());
  }

  Future<void> _save() async {
    final messenger = ScaffoldMessenger.of(context);
    String? problem;
    if (_name.text.trim().isEmpty) problem = 'Give it a name.';
    if (_snippet.isEmpty && _command.text.trim().isEmpty) problem ??= 'Type a command, or pick a snippet.';
    if (_hosts.isEmpty && _tags.isEmpty) problem ??= 'Pick hosts or tags.';
    if (_runner.isEmpty) problem ??= 'Pick the runner.';
    if (_custom == null && _repeat == Repeat.once && !_at.isAfter(DateTime.now())) problem ??= 'Pick a time in the future.';
    if (problem != null) {
      messenger.showSnackBar(SnackBar(content: Text(problem)));
      return;
    }
    final old = widget.job;
    final job = JobDto(
      id: old?.id ?? AppState.newId(),
      name: _name.text.trim(),
      command: _snippet.isEmpty ? _command.text.trim() : '',
      snippetId: _snippet,
      hostIds: _hosts.toList(),
      tags: _tags.toList(),
      schedule: _schedule(),
      runner: _runner,
      parallel: old?.parallel ?? 4,
      timeoutS: old?.timeoutS ?? 120,
      maxHosts: old?.maxHosts ?? 20,
      enabled: old?.enabled ?? true,
      notify: _notify,
      nextRun: old?.nextRun ?? BigInt.zero,
      runNow: old?.runNow ?? BigInt.zero,
    );
    try {
      core.planJob(job: job);
    } catch (e) {
      messenger.showSnackBar(SnackBar(content: Text("It can't run: $e")));
      return;
    }
    await core.upsertJob(job: job);
    await widget.state.save();
    if (mounted) Navigator.pop(context, job);
  }

  @override
  Widget build(BuildContext context) {
    final hosts = core.listHosts();
    final snippets = core.listSnippets().where((s) => s.params.isEmpty).toList();
    final allTags = {for (final h in hosts) ...h.tags}.toList()..sort();
    final runners = [..._devices.where((d) => d.id != widget.state.deviceId)];
    if (_runner.isNotEmpty && !runners.any((d) => d.id == _runner)) {
      runners.add(SyncDevice(id: _runner, name: _Devices.name(_runner), firstSeen: DateTime(2000), lastSeen: DateTime(2000), records: 0));
    }
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.job == null ? 'New job' : 'Edit job'),
        actions: [TextButton(onPressed: _save, child: const Text('Save'))],
      ),
      body: ListView(padding: const EdgeInsets.all(16), children: [
        if (widget.job != null)
          const Padding(
            padding: EdgeInsets.only(bottom: 8),
            child: Text('Changing the command, schedule, runner or hosts means approving it again.'),
          ),
        TextField(controller: _name, decoration: const InputDecoration(labelText: 'Name', hintText: 'Weekly updates')),
        const SizedBox(height: 12),
        DropdownButtonFormField<String>(
          value: _snippet,
          decoration: const InputDecoration(labelText: 'Runs'),
          items: [
            const DropdownMenuItem(value: '', child: Text('A command')),
            for (final s in snippets) DropdownMenuItem(value: s.id, child: Text('Snippet: ${s.name}')),
          ],
          onChanged: (v) => setState(() => _snippet = v ?? ''),
        ),
        if (_snippet.isEmpty)
          TextField(
            controller: _command,
            autocorrect: false,
            enableSuggestions: false,
            minLines: 1,
            maxLines: 4,
            style: const TextStyle(fontFamily: 'monospace'),
            decoration: const InputDecoration(
              labelText: 'Command',
              hintText: 'sudo apt-get -y upgrade',
              helperText: 'Runs with no terminal and no input: sudo must not ask for a password.',
            ),
          ),
        const SizedBox(height: 16),
        Text('When', style: Theme.of(context).textTheme.titleSmall),
        if (_custom != null)
          ListTile(
            contentPadding: EdgeInsets.zero,
            title: Text(describeSchedule(_custom!)),
            subtitle: const Text('Set on the command line'),
            trailing: TextButton(onPressed: () => setState(() => _custom = null), child: const Text('Change')),
          )
        else ...[
          Wrap(spacing: 6, children: [
            for (final r in Repeat.values)
              ChoiceChip(
                label: Text(switch (r) { Repeat.once => 'Once', Repeat.daily => 'Daily', Repeat.weekly => 'Weekly', Repeat.monthly => 'Monthly' }),
                selected: _repeat == r,
                onSelected: (_) => setState(() => _repeat = r),
              ),
          ]),
          if (_repeat == Repeat.once)
            ListTile(
              contentPadding: EdgeInsets.zero,
              leading: const Icon(Icons.event),
              title: Text(formatLocal(_at)),
              subtitle: const Text('In this phone\'s time'),
              onTap: () async {
                final d = await showDatePicker(context: context, initialDate: _at, firstDate: DateTime.now(), lastDate: DateTime.now().add(const Duration(days: 365)));
                if (d == null || !mounted) return;
                final t = await showTimePicker(context: context, initialTime: TimeOfDay.fromDateTime(_at));
                if (t == null) return;
                setState(() => _at = DateTime(d.year, d.month, d.day, t.hour, t.minute));
              },
            )
          else ...[
            if (_repeat == Repeat.weekly)
              DropdownButtonFormField<int>(
                value: _weekday,
                decoration: const InputDecoration(labelText: 'Day'),
                items: [for (var i = 0; i < 7; i++) DropdownMenuItem(value: i, child: Text(weekdays[i]))],
                onChanged: (v) => setState(() => _weekday = v ?? 0),
              ),
            if (_repeat == Repeat.monthly)
              DropdownButtonFormField<int>(
                value: _day,
                decoration: const InputDecoration(labelText: 'Day of the month'),
                items: [for (var i = 1; i <= 28; i++) DropdownMenuItem(value: i, child: Text(ordinal(i)))],
                onChanged: (v) => setState(() => _day = v ?? 1),
              ),
            ListTile(
              contentPadding: EdgeInsets.zero,
              leading: const Icon(Icons.access_time),
              title: Text('At ${two(_time.hour)}:${two(_time.minute)}'),
              onTap: () async {
                final t = await showTimePicker(context: context, initialTime: _time);
                if (t != null) setState(() => _time = t);
              },
            ),
            TextField(
              controller: _tz,
              autocorrect: false,
              decoration: const InputDecoration(labelText: 'Time zone', helperText: 'As the runner knows it: Europe/London, America/New_York, UTC'),
            ),
          ],
        ],
        const SizedBox(height: 16),
        Text('Where', style: Theme.of(context).textTheme.titleSmall),
        if (allTags.isNotEmpty)
          Wrap(spacing: 6, children: [
            for (final t in allTags)
              FilterChip(
                label: Text('#$t'),
                selected: _tags.contains(t),
                onSelected: (v) => setState(() => v ? _tags.add(t) : _tags.remove(t)),
              ),
          ]),
        for (final h in hosts)
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            value: _hosts.contains(h.id),
            title: Text(h.label.isEmpty ? h.address : h.label),
            subtitle: h.useCertificate == true ? null : const Text('No certificate sign-in: a runner can\'t sign in'),
            onChanged: (v) => setState(() => v == true ? _hosts.add(h.id) : _hosts.remove(h.id)),
          ),
        const SizedBox(height: 16),
        DropdownButtonFormField<String>(
          value: _runner.isEmpty ? null : _runner,
          decoration: const InputDecoration(labelText: 'Runner', helperText: 'The device that runs it: myterm runner join'),
          items: [for (final d in runners) DropdownMenuItem(value: d.id, child: Text(d.name.isEmpty ? d.id.substring(0, 8) : d.name))],
          onChanged: (v) => setState(() => _runner = v ?? ''),
        ),
        const SizedBox(height: 12),
        DropdownButtonFormField<String>(
          value: _notify,
          decoration: const InputDecoration(labelText: 'Alerts (through the runner\'s webhook)'),
          items: const [
            DropdownMenuItem(value: 'failures', child: Text('When it fails')),
            DropdownMenuItem(value: 'always', child: Text('Every run')),
            DropdownMenuItem(value: 'never', child: Text('Never')),
          ],
          onChanged: (v) => setState(() => _notify = v ?? 'failures'),
        ),
      ]),
    );
  }
}

// ------------------------------------------------------------ approval key

class ApprovalKeyScreen extends StatefulWidget {
  const ApprovalKeyScreen({super.key, required this.state});
  final AppState state;

  @override
  State<ApprovalKeyScreen> createState() => _ApprovalKeyScreenState();
}

class _ApprovalKeyScreenState extends State<ApprovalKeyScreen> {
  HardwareKey? _key;
  bool _loading = true;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final k = await Native.approvalKey();
      if (k != null) await _publish(k);
      setState(() {
        _key = k;
        _loading = false;
      });
    } catch (e) {
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  Future<void> _publish(HardwareKey k) async {
    await widget.state.core.publishApprovalKey(publicSec1: k.publicSec1, protection: k.protection, name: widget.state.deviceName);
    await widget.state.save();
  }

  Future<void> _create({bool replace = false}) async {
    setState(() => _loading = true);
    try {
      if (replace) await Native.deleteApprovalKey();
      final k = await Native.createApprovalKey();
      await _publish(k);
      setState(() {
        _key = k;
        _error = null;
      });
    } catch (e) {
      setState(() => _error = '$e');
    }
    setState(() => _loading = false);
  }

  @override
  Widget build(BuildContext context) {
    final k = _key;
    return Scaffold(
      appBar: AppBar(title: const Text('Approval key')),
      body: _loading
          ? const Center(child: CircularProgressIndicator())
          : ListView(padding: const EdgeInsets.all(16), children: [
              const Text(
                'This phone approves scheduled jobs by signing them with its own key, kept in the phone\'s secure hardware and '
                'used only after a fingerprint or screen-lock check. A runner trusts the key only once you tell it to, on the runner.',
              ),
              const SizedBox(height: 16),
              if (_error != null) Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error)),
              if (k == null)
                FilledButton.icon(onPressed: _create, icon: const Icon(Icons.key), label: const Text('Create approval key'))
              else ...[
                Text('Fingerprint', style: Theme.of(context).textTheme.titleSmall),
                SelectableText(widget.state.core.approvalKeyFingerprint(publicSec1: k.publicSec1), style: const TextStyle(fontFamily: 'monospace', fontSize: 18)),
                const SizedBox(height: 4),
                Text('ECDSA P-256 in ${k.protection}'),
                const SizedBox(height: 16),
                const Text('On the runner, run:'),
                Container(
                  width: double.infinity,
                  margin: const EdgeInsets.symmetric(vertical: 8),
                  padding: const EdgeInsets.all(8),
                  color: Theme.of(context).colorScheme.surfaceContainerHighest,
                  child: const SelectableText('myterm runner trust', style: TextStyle(fontFamily: 'monospace')),
                ),
                const Text('and check it shows the same fingerprint before you answer yes.'),
                const SizedBox(height: 24),
                OutlinedButton(
                  onPressed: () async {
                    final ok = await showDialog<bool>(
                      context: context,
                      builder: (ctx) => AlertDialog(
                        title: const Text('Make a new approval key?'),
                        content: const Text('Approvals signed with the old key stop counting, and each runner has to trust the new one (myterm runner trust).'),
                        actions: [
                          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
                          FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('New key')),
                        ],
                      ),
                    );
                    if (ok == true) await _create(replace: true);
                  },
                  child: const Text('Make a new key'),
                ),
              ],
            ]),
    );
  }
}
