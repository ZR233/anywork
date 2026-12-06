import 'dart:async';
import 'dart:math' as math;

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/widgets/studio_menu_button.dart';
import 'started_mcp_section.dart';
import 'started_items_state.dart';
import 'status_view.dart';

/// Official menu owns focus, Escape dismissal and viewport positioning. Only
/// the menu content observes services; progress never rebuilds its trigger.
class StartedItemsEntry extends StatelessWidget {
  const StartedItemsEntry({required this.threadId, super.key});
  final String threadId;

  @override
  Widget build(BuildContext context) => StartedItemsMenu(
    panelBuilder: (context) => StartedItemsConnector(
      threadId: threadId,
      observe: MenuController.maybeIsOpenOf(context)!,
    ),
  );
}

/// Production menu chrome shared with component previews. The anchor owns
/// visibility; the panel observes services only while that anchor is open.
class StartedItemsMenu extends StatelessWidget {
  const StartedItemsMenu({required this.panelBuilder, super.key});

  final WidgetBuilder panelBuilder;

  @override
  Widget build(BuildContext context) => StudioMenuButton.icon(
    buttonKey: StudioDriverKeys.statusStartedItems,
    tooltip: context.l10n.statusCapabilitiesTitle,
    icon: const Icon(Icons.tune_outlined, size: 18),
    buttonStyle: IconButton.styleFrom(
      visualDensity: VisualDensity.compact,
      minimumSize: const Size.square(32),
      maximumSize: const Size.square(32),
      padding: EdgeInsets.zero,
    ),
    menuStyle: MenuStyle(
      padding: const WidgetStatePropertyAll(EdgeInsets.zero),
      backgroundColor: WidgetStatePropertyAll(
        context.colors.surfaceContainerLowest,
      ),
      shape: WidgetStatePropertyAll(
        RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(StudioRadii.md),
          side: BorderSide(color: context.colors.outlineVariant),
        ),
      ),
    ),
    menuChildren: [
      SizedBox(
        width: math.max(
          0,
          math.min(360, MediaQuery.sizeOf(context).width - 32),
        ),
        child: ConstrainedBox(
          constraints: BoxConstraints(
            maxHeight: math.max(0, MediaQuery.sizeOf(context).height - 96),
          ),
          child: SingleChildScrollView(
            primary: false,
            padding: const EdgeInsets.all(12),
            child: Builder(builder: panelBuilder),
          ),
        ),
      ),
    ],
  );
}

class StartedItemsConnector extends ConsumerStatefulWidget {
  const StartedItemsConnector({
    required this.threadId,
    required this.observe,
    super.key,
  });
  final String threadId;
  final bool observe;

  @override
  ConsumerState<StartedItemsConnector> createState() =>
      _StartedItemsConnectorState();
}

class _StartedItemsConnectorState extends ConsumerState<StartedItemsConnector> {
  void Function()? _releaseLspObservation;

  @override
  void initState() {
    super.initState();
    if (widget.observe) _attachLspObservation(widget.threadId);
  }

  @override
  void didUpdateWidget(covariant StartedItemsConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.threadId != widget.threadId ||
        oldWidget.observe != widget.observe) {
      _releaseLspObservation?.call();
      _releaseLspObservation = null;
      if (widget.observe) _attachLspObservation(widget.threadId);
    }
  }

  void _attachLspObservation(String threadId) {
    _releaseLspObservation = ref
        .read(startedItemsViewModelProvider(threadId).notifier)
        .observeServices();
  }

  @override
  void dispose() {
    _releaseLspObservation?.call();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final threadId = widget.threadId;
    final state = ref.watch(startedItemsViewModelProvider(threadId));
    final commands = ref.read(startedItemsViewModelProvider(threadId).notifier);
    return state.when(
      data: (value) => StartedItemsPanel(
        state: value,
        onReconnectMcp: (id) => unawaited(commands.reconnectMcp(id)),
        onReconnectLsp: (id) => unawaited(commands.reconnectLsp(id)),
      ),
      loading: () => StartedEmptyRow(label: context.l10n.settingsStateChecking),
      error: (error, stack) => Tooltip(
        message: error.toString(),
        child: StartedServiceRow(
          icon: Icons.error_outline,
          name: context.l10n.statusCapabilitiesTitle,
          status: StartedServiceStatus.failed,
        ),
      ),
    );
  }
}

/// No providers, commands or resource ownership below this boundary.
class StartedItemsPanel extends StatelessWidget {
  const StartedItemsPanel({
    required this.state,
    this.onLoadMoreSkills,
    this.onLoadMoreMcpState,
    this.onLoadMoreLspState,
    required this.onReconnectMcp,
    required this.onReconnectLsp,
    super.key,
  });

  final StartedItemsState state;
  final VoidCallback? onLoadMoreSkills;
  final VoidCallback? onLoadMoreMcpState;
  final VoidCallback? onLoadMoreLspState;
  final void Function(String? id) onReconnectMcp;
  final void Function(String id) onReconnectLsp;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      StartedSkillsSection(
        skills: state.skills,
        total: state.skillsTotal,
        hasMore: state.skillsHasMore,
        loading: state.skillsLoading,
        onLoadMore: onLoadMoreSkills,
      ),
      StartedMcpSection(
        services: state.mcp,
        total: state.mcpSync.isReady ? state.mcpStateTotal : null,
        sync: state.mcpSync,
        emptyLabel: state.mcpSync.isReady
            ? context.l10n.settingsMcpEmptyTitle
            : null,
        pending: state.pending,
        errors: state.errors,
        hasMore: state.mcpStateHasMore,
        loadingMore: state.mcpStateLoading,
        onLoadMore: onLoadMoreMcpState,
        onReconnect: onReconnectMcp,
        onReconnectAll: () => onReconnectMcp(null),
      ),
      StartedGroupHeading(
        title: context.l10n.statusLspSection,
        count: state.lspSync.isReady ? state.lspStateTotal : null,
        sync: state.lspSync,
      ),
      if (state.lsp.isEmpty && state.lspSync.isReady)
        StartedEmptyRow(label: context.l10n.settingsLspEmptyTitle),
      for (final server in state.lsp)
        StartedServiceRow(
          key: StudioDriverKeys.statusLspServer(server.id),
          icon: Icons.terminal_outlined,
          name: server.name,
          status: server.status,
          percentage: server.percentage,
          diagnostic: state.errors['lsp:${server.id}'] ?? server.diagnostic,
          action: server.canReconnect
              ? StartedReconnectButton(
                  key: StudioDriverKeys.lspResetServer(server.id),
                  pending: state.pending.contains('lsp:${server.id}'),
                  error: state.errors['lsp:${server.id}'],
                  onPressed: state.pending.contains('lsp:${server.id}')
                      ? null
                      : () => onReconnectLsp(server.id),
                )
              : null,
        ),
      if (state.lspStateHasMore)
        TextButton(
          onPressed: state.lspStateLoading ? null : onLoadMoreLspState,
          child: Text(
            state.lspStateLoading
                ? context.l10n.settingsStateChecking
                : '${state.lsp.length}/${state.lspStateTotal}',
          ),
        ),
    ],
  );
}

/// The shared skill section used by Native and ACP capability menus.
class StartedSkillsSection extends StatelessWidget {
  const StartedSkillsSection({
    required this.skills,
    this.total,
    this.hasMore = false,
    this.loading = false,
    this.onLoadMore,
    this.showDivider = true,
    this.showEmpty = false,
    super.key,
  });

  final List<String> skills;
  final int? total;
  final bool hasMore;
  final bool loading;
  final VoidCallback? onLoadMore;
  final bool showDivider;
  final bool showEmpty;

  @override
  Widget build(BuildContext context) {
    if (skills.isEmpty && !showEmpty) return const SizedBox.shrink();
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        StartedGroupHeading(
          title: context.l10n.statusSkillsSection,
          count: total,
          action: hasMore
              ? TextButton(
                  onPressed: loading ? null : onLoadMore,
                  child: Text(
                    loading
                        ? context.l10n.settingsStateChecking
                        : '${skills.length}/${total ?? skills.length}',
                  ),
                )
              : null,
        ),
        for (final skill in skills)
          StartedServiceRow(
            key: StudioDriverKeys.statusActiveSkill(skill),
            icon: Icons.extension_outlined,
            name: skill,
          ),
        if (showDivider) const Divider(height: 20),
      ],
    );
  }
}
