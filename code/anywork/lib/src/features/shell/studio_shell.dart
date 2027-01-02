import '../../presentation/providers/account_domains.dart';
import '../../presentation/providers/cost_ledger_provider.dart';
import '../../domain/models/cost_ledger.dart';
import '../settings/accounts/widgets/account_billing_control.dart';
import '../../shared/billing/cost_overview.dart';
import 'session_cost_dialog.dart';
import '../../presentation/providers/session_costs_store.dart';

import 'dart:async';

import 'package:anywork_client/accounts.dart' show AccountSummary;
import 'package:anywork_client/studio_client.dart'
    show AnyworkClient, DomainSyncPhase, DomainSyncStatus, PlanRuntimeView;
import 'package:material_ui/material_ui.dart';
import 'package:flutter/gestures.dart' show DragStartBehavior;
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'package:anywork_client/desktop_files.dart';

import '../../platform/local_file_dialogs.dart';
import '../../app/app_graph.dart';
import '../../app/routing/app_route.dart';
import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/observe_client.dart';
import '../../presentation/providers/typed_observation.dart';
import '../../presentation/providers/project_store.dart';
import '../../presentation/providers/selection_store.dart';
import '../../presentation/providers/thread_session_store.dart';
import '../../presentation/providers/thread_directory_store.dart';

import '../../shared/studio_loading.dart';
import '../../shared/recovery_check_status.dart';
import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';

import '../../l10n/studio_l10n.dart';
import '../../platform/studio_platform.dart';
import '../../platform/host_app_icons.dart';
import '../../platform/file_picking.dart';
import '../../platform/terminal_launcher.dart';
import '../../platform/vscode_launcher.dart';
import '../../platform/zed_launcher.dart';
import '../../shared/studio_chrome.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/speech/conversation_speech_scope.dart';
import '../../shared/widgets/studio_menu_button.dart';
import '../../shared/delegation_labels.dart';
import 'agent_list_button.dart';
import '../settings/settings_common.dart';
import '../settings/settings_section.dart';
import '../settings/settings_ssh_password_dialog.dart';
import '../settings/settings_ssh_server_dialog.dart';
import '../settings/settings_remote_directory_dialog.dart';
import '../conversation/composer/composer.dart';
import '../conversation/composer/view_models/conversation_backend_view_model.dart';
import '../conversation/acp/connectors/acp_workspace_connector.dart';
import '../agent_info/connectors/agent_info_panel_connector.dart';
import '../agent_info/view_models/agent_list_handoff.dart';
import '../conversation/workspace/conversation_workspace.dart';
import '../conversation/timeline/view_models/thread_runtime_fields.dart';
import '../status/thread_status_bar.dart';
import '../status/connectors/workflow_graph_connectors.dart';
import '../conversation/timeline/live_status/live_status_bar.dart';
import '../conversation/timeline/connectors/timeline_connector.dart';
import '../conversation/timeline/connectors/timeline_read_demand_viewport.dart';
import '../conversation/timeline/connectors/plan_detail_connector.dart';
import '../conversation/timeline/connectors/plan_history_connector.dart';
import '../conversation/timeline/connectors/file_reading_panel.dart';
import '../conversation/timeline/view_models/timeline_view_model.dart';
import '../conversation/timeline/widgets/timeline_interaction_card.dart';
import '../../shared/latest_scroll.dart';
import '../todo/todo_panel.dart';
import 'shell_view.dart';
import 'sidebar/sidebar_views.dart';
import 'sidebar/sidebar_connectors.dart';
import 'sidebar/thread_restore_pending.dart';
import 'worktree_status_pill.dart';
import '../conversation/widgets/missing_worktree_banner.dart';
import '../update/connectors/sidebar_footer_connector.dart';

part 'studio_sidebar.dart';
part 'add_project_dialog.dart';
part 'sidebar_entries.dart';
part 'runtime_banners.dart';
part 'studio_shell_chrome.dart';
part 'studio_startup.dart';
part 'agent_workspace_pane.dart';

class StudioShell extends ConsumerStatefulWidget {
  const StudioShell({super.key});

  @override
  ConsumerState<StudioShell> createState() => _StudioShellState();
}

class _StudioShellState extends ConsumerState<StudioShell> {
  static const _sidebarDividerWidth = 5.0;
  final _scaffoldKey = GlobalKey<ScaffoldState>();
  final _workspaceKey = GlobalKey<ConversationWorkspaceState>();
  final _sidebarKey = GlobalKey<_SidebarState>();
  // Header/runtime updates must not update the independent sidebar subtree.
  late final _sidebarWidget = _Sidebar(
    key: _sidebarKey,
    onNavigate: () => _scaffoldKey.currentState?.closeDrawer(),
  );
  final _startupClock = Stopwatch()..start();

  bool _reportedReady = false;
  double? _sidebarWidth;
  bool _sidebarHidden = false;
  bool _sidebarDragging = false;
  GeneralSettingsView _general = const GeneralSettingsView();
  int _sidebarDraftVersion = 0;
  // KeyUp and focus loss share this edit's save; the Client orders distinct edits.
  (int, Future<void>)? _sidebarSave;

  Future<void> _persistWidth() {
    final submitted = _sidebarWidth;
    if (submitted == null) return Future.value();
    final version = _sidebarDraftVersion;
    final pending = _sidebarSave;
    if (pending != null && pending.$1 == version) return pending.$2;
    late final Future<void> completion;
    completion = _saveSidebarWidth(submitted, version).whenComplete(() {
      if (identical(_sidebarSave?.$2, completion)) _sidebarSave = null;
    });
    _sidebarSave = (version, completion);
    return completion;
  }

  Future<void> _saveSidebarWidth(double submitted, int version) async {
    try {
      await _saveSidebarPreferences(
        ref,
        general: _general,
        width: submitted.round(),
      );
      if (mounted && _sidebarDraftVersion == version) {
        setState(() => _sidebarWidth = null);
      }
    } catch (error) {
      if (mounted && _sidebarDraftVersion == version) {
        setState(() => _sidebarWidth = null);
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(error.toString())));
      }
    }
  }

  void _setSidebarWidth(double? width) {
    setState(() {
      _sidebarDraftVersion++;
      _sidebarWidth = width;
    });
  }

  void _adjustSidebarWidth(double delta, double width, double maximumWidth) {
    _setSidebarWidth(
      ((_sidebarWidth ?? width).clamp(300.0, maximumWidth) + delta).clamp(
        300.0,
        maximumWidth,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final startup = ref.watch(shellStartupViewProvider);
    _general = ref.watch(shellGeneralProvider);
    final savedWidth = _general.sidebarWidth;
    final desiredWidth = _sidebarWidth ?? savedWidth.toDouble();
    return Builder(
      builder: (context) {
        // 初次无数据才使用启动页；已有 chrome 时后续刷新/重连不整页替换已显示内容。
        if (!startup.ready) {
          return startup.error != null
              ? _StudioFatalError(error: startup.error!)
              : const _StudioStartup();
        }
        final selection = ref.watch(shellSelectionProvider);
        final chrome = ref.watch(shellChromeViewProvider);
        final header = ref.watch(headerViewProvider);
        if (!_reportedReady) {
          _reportedReady = true;
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) {
              debugPrint(
                'startup_stage=first_usable_frame elapsed_ms=${_startupClock.elapsedMilliseconds}',
              );
              final client = ref.read(anyworkClientProvider);
              final selection = client.selection.state;
              if (selection.selectedProjectId == null &&
                  selection.selectedThreadId == null) {
                unawaited(
                  client.directoryCommands.beginStandaloneThread().catchError(
                    (Object _) {},
                  ),
                );
              } else {
                unawaited(client.directoryCommands.openSelectedThread());
              }
            }
          });
        }
        return LayoutBuilder(
          builder: (context, constraints) {
            final compact =
                constraints.maxWidth < StudioLayout.compactBreakpoint ||
                MediaQuery.textScalerOf(context).scale(14) >= 21;
            final overlay = compact || _sidebarHidden;
            final maximumWidth =
                (constraints.maxWidth - 600 - _sidebarDividerWidth).clamp(
                  300.0,
                  440.0,
                );
            final width = desiredWidth.clamp(300.0, maximumWidth);
            final scaffold = Scaffold(
              key: _scaffoldKey,
              onDrawerChanged: (_) =>
                  _sidebarKey.currentState?.retireNavigation(),
              drawer: overlay
                  ? Drawer(
                      width: (constraints.maxWidth - 24).clamp(0.0, 360.0),
                      child: _sidebarWidget,
                    )
                  : null,
              backgroundColor: context.colors.surface,
              body: KeyedSubtree(
                key: StudioDriverKeys.shell,
                child: Row(
                  children: [
                    if (!overlay) ...[
                      SizedBox(width: width, child: _sidebarWidget),
                      Semantics(
                        key: StudioDriverKeys.sidebarResize,
                        label: context.l10n.sidebarResize,
                        slider: true,
                        value: '${width.round()}',
                        increasedValue:
                            '${(width + 16).clamp(300, maximumWidth).round()}',
                        decreasedValue:
                            '${(width - 16).clamp(300, maximumWidth).round()}',
                        onIncrease: () {
                          _adjustSidebarWidth(16, width, maximumWidth);
                          unawaited(_persistWidth());
                        },
                        onDecrease: () {
                          _adjustSidebarWidth(-16, width, maximumWidth);
                          unawaited(_persistWidth());
                        },
                        child: MouseRegion(
                          cursor: SystemMouseCursors.resizeColumn,
                          child: GestureDetector(
                            dragStartBehavior: DragStartBehavior.down,
                            onHorizontalDragStart: (_) {
                              _sidebarDragging = true;
                            },
                            onHorizontalDragUpdate: (event) =>
                                _adjustSidebarWidth(
                                  event.delta.dx,
                                  width,
                                  maximumWidth,
                                ),
                            onHorizontalDragEnd: (_) {
                              _sidebarDragging = false;
                              unawaited(_persistWidth());
                            },
                            onHorizontalDragCancel: () {
                              if (_sidebarDragging) {
                                _sidebarDragging = false;
                                _setSidebarWidth(null);
                              }
                            },
                            onDoubleTap: () {
                              _setSidebarWidth(336);
                              unawaited(_persistWidth());
                            },
                            child: Container(
                              width: _sidebarDividerWidth,
                              color: context.colors.outlineVariant.withValues(
                                alpha: .5,
                              ),
                            ),
                          ),
                        ),
                      ),
                    ],
                    Expanded(
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: context.colors.surface,
                        ),
                        child: Column(
                          children: [
                            Row(
                              children: [
                                IconButton(
                                  key: const ValueKey('sidebar-toggle'),
                                  tooltip: context.l10n.sidebarNavigation,
                                  onPressed: () {
                                    if (overlay) {
                                      _scaffoldKey.currentState?.openDrawer();
                                    } else {
                                      setState(() => _sidebarHidden = true);
                                    }
                                  },
                                  icon: Icon(
                                    overlay ? Icons.menu : Icons.chevron_left,
                                  ),
                                ),
                                if (_sidebarHidden && !compact)
                                  IconButton(
                                    tooltip: context.l10n.sidebarNavigation,
                                    onPressed: () =>
                                        setState(() => _sidebarHidden = false),
                                    icon: const Icon(Icons.chevron_right),
                                  ),
                                Expanded(
                                  child: SessionHeader(
                                    state: header,
                                    onOpenAgents: () => _workspaceKey
                                        .currentState
                                        ?.toggleAgentList(),
                                  ),
                                ),
                              ],
                            ),
                            if (startup.directoryError case final error?)
                              MaterialBanner(
                                key: const ValueKey(
                                  'project-directory-failure',
                                ),
                                leading: const Icon(Icons.sync_problem),
                                content: Text(error),
                                actions: [
                                  TextButton(
                                    key: const ValueKey(
                                      'project-directory-retry',
                                    ),
                                    onPressed: () => ref
                                        .read(anyworkClientProvider)
                                        .retryResource<ProjectDirectoryState>(),
                                    child: Text(context.l10n.runtimeFatalRetry),
                                  ),
                                ],
                              ),
                            const _PersistenceStatusPanel(),
                            const _StartupRecoveryBanner(),
                            if (chrome.applicationRecoveryIssues.isNotEmpty)
                              _ApplicationRecoveryBanner(
                                issues: chrome.applicationRecoveryIssues,
                              ),
                            const RecoveryCheckStatus(showChecking: false),
                            const Divider(height: 1),
                            Expanded(
                              child: TimelineReadDemandViewport(
                                ownerIdentity: ref
                                    .read(appGraphProvider)
                                    .timeline,
                                onDemand: ref
                                    .read(appGraphProvider)
                                    .timeline
                                    .updateReadDemand,
                                child: ConversationSpeechScope(
                                  key: ValueKey((
                                    selection.selectedThreadId,
                                    ifNoThread:
                                        selection.selectedThreadId == null
                                        ? selection.selectedProjectId
                                        : null,
                                  )),
                                  isCurrent: () =>
                                      _isCurrentSpeechWorkspace(selection),
                                  child: AgentWorkspacePane(
                                    workspaceKey: _workspaceKey,
                                    threadId: selection.selectedThreadId,
                                    needsOpen: selection.needsOpen,
                                  ),
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            );
            // The floating surface follows the conversation area as the
            // sidebar resizes or moves into a drawer.
            return SnackBarTheme(
              data: SnackBarTheme.of(context).copyWith(
                insetPadding: EdgeInsetsDirectional.fromSTEB(
                  overlay ? 16 : width + _sidebarDividerWidth + 16,
                  0,
                  16,
                  12,
                ).resolve(Directionality.of(context)),
              ),
              child: scaffold,
            );
          },
        );
      },
    );
  }

  bool _isCurrentSpeechWorkspace(SelectionStoreState expected) {
    final current = ref.read(anyworkClientProvider).selection.state;
    return current.selectedThreadId == expected.selectedThreadId &&
        (expected.selectedThreadId != null ||
            current.selectedProjectId == expected.selectedProjectId);
  }
}
