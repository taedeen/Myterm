import 'package:flutter/material.dart';

import '../app_state.dart';
import '../jobs.dart';
import 'connections_screen.dart';
import 'jobs_screen.dart';
import 'settings_screen.dart';
import 'vault_screen.dart';

/// Bottom navigation: Vaults · Connections · Jobs · Settings.
class HomeShell extends StatefulWidget {
  const HomeShell({super.key, required this.state});
  final AppState state;

  @override
  State<HomeShell> createState() => _HomeShellState();
}

class _HomeShellState extends State<HomeShell> {
  int _tab = 0;

  /// Jobs that need approving (or renewing within a week).
  int get _attention {
    if (!widget.state.unlocked) return 0;
    try {
      final now = DateTime.now();
      return widget.state.core.listJobs().where((j) {
        if (!j.enabled) return false;
        final st = JobState.parse(widget.state.core.jobStatus(jobId: j.id));
        return st.state == 'needs_approval' || st.state == 'approval_expired' || st.endsSoon(now);
      }).length;
    } catch (_) {
      return 0;
    }
  }

  @override
  Widget build(BuildContext context) {
    final pages = [
      VaultScreen(state: widget.state),
      ConnectionsScreen(state: widget.state),
      JobsScreen(state: widget.state),
      SettingsScreen(state: widget.state),
    ];
    return ListenableBuilder(
      listenable: widget.state,
      builder: (context, _) => Scaffold(
      body: SafeArea(child: IndexedStack(index: _tab, children: pages)),
      bottomNavigationBar: NavigationBar(
        selectedIndex: _tab,
        onDestinationSelected: (i) => setState(() => _tab = i),
        destinations: [
          const NavigationDestination(icon: Icon(Icons.inventory_2_outlined), label: 'Vaults'),
          NavigationDestination(
            icon: Badge(
              isLabelVisible: widget.state.liveCount > 0,
              label: Text('${widget.state.liveCount}'),
              child: const Icon(Icons.terminal),
            ),
            label: 'Connections',
          ),
          NavigationDestination(
            icon: Badge(
              isLabelVisible: _attention > 0,
              label: Text('$_attention'),
              child: const Icon(Icons.schedule),
            ),
            label: 'Jobs',
          ),
          const NavigationDestination(icon: Icon(Icons.settings), label: 'Settings'),
        ],
      ),
    ),
    );
  }
}
