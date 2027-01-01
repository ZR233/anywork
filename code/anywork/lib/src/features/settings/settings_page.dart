import 'package:anywork_client/accounts.dart' show NativeAccountIdentity;
import 'package:anywork_client/studio_client.dart'
    show
        DeepSeekWebFetchEnabledCommand,
        DeepSeekWebSearchEnabledCommand,
        ProjectDirectoryState;

import '../../domain/models/studio_models.dart'
    show StudioProject, McpScope, SshMcpScope;
import '../../presentation/providers/account_domains.dart';
import '../../presentation/providers/project_store.dart';
import '../../presentation/providers/selection_store.dart';
import '../shell/studio_shell.dart' show showAddProjectDialog;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../app/theme/studio_tokens.dart';
import '../../app/routing/app_route.dart';
import '../../presentation/providers/client_provider.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/studio_badges.dart';
import 'settings_agents_tab.dart';
import 'settings_general_tab.dart';
import 'settings_instructions_tab.dart';
import 'settings_lsp_tab.dart';
import 'settings_mcp_tab.dart';
import '../modes/modes.dart' show ModeCatalogTab;
import 'accounts/connectors/accounts_connector.dart';
import 'settings_scope.dart';
import 'settings_section.dart';
import 'settings_project_selector.dart';
import 'settings_security_tab.dart';
import 'settings_skills_tab.dart';
import 'settings_ssh_tab.dart';
import 'statistics/statistics.dart';
import 'settings_views.dart';
import 'bots/bots.dart';

class SettingsPage extends StatelessWidget {
  const SettingsPage({
    this.section = SettingsSection.accounts,
    this.scope = SettingsScope.global,
    this.projectId,
    this.skillSourceProjectId,
    this.mcpSshAlias,
    this.accountChild,
    this.routeVisible = true,
    super.key,
  });

  final SettingsSection section;
  final SettingsScope scope;
  final String? projectId;
  final String? skillSourceProjectId;
  final String? mcpSshAlias;
  final Widget? accountChild;
  final bool routeVisible;

  @override
  Widget build(BuildContext context) => DefaultTabController(
    length: _settingsTabs.length,
    initialIndex:
        (scope == SettingsScope.project ? section.inProject : section).index,
    child: _SettingsPageBody(
      destination: SettingsRoute(
        section: section,
        scope: scope,
        projectId: projectId,
        skillSourceProjectId: skillSourceProjectId,
        mcpSshAlias: mcpSshAlias,
      ),
      accountChild: accountChild,
      routeVisible: routeVisible,
    ),
  );
}

class _SettingsPageBody extends ConsumerWidget {
  const _SettingsPageBody({
    required this.destination,
    required this.routeVisible,
    this.accountChild,
  });

  final SettingsRoute destination;
  final Widget? accountChild;
  final bool routeVisible;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    // 页面只观察 Client 的公共 topic 镜像；首个 canonical 到达前显示占位。
    final readiness = ref.watch(settingsPageReadinessProvider);
    if (!readiness.ready) {
      // 仅在首帧尚无任何 canonical 设置视图时占位。
      return Scaffold(
        body: Center(
          child: readiness.error == null
              ? const CircularProgressIndicator()
              : Text(readiness.error!),
        ),
      );
    }
    return Scaffold(
      backgroundColor: context.colors.surface,
      body: KeyedSubtree(
        key: StudioDriverKeys.settingsPage,
        child: _SettingsRouteVisibilitySync(
          section: destination.effectiveSection,
          global: destination.scope == SettingsScope.global,
          routeVisible: routeVisible,
          child: _SettingsScaffold(
            destination: destination,
            accountChild: accountChild,
            routeVisible: routeVisible,
          ),
        ),
      ),
    );
  }
}

/// Derives display visibility from the committed route section.
///
/// 设置壳保活已访问过的 tab；可见性只决定各数据页的显示观察，不接线 topic lease。
/// account 写入延到微任务，避免在 build/通知阶段直接改 account。
class _SettingsRouteVisibilitySync extends ConsumerStatefulWidget {
  const _SettingsRouteVisibilitySync({
    required this.section,
    required this.routeVisible,
    required this.global,
    required this.child,
  });

  final SettingsSection section;
  final bool routeVisible;
  final bool global;
  final Widget child;

  @override
  ConsumerState<_SettingsRouteVisibilitySync> createState() =>
      _SettingsRouteVisibilitySyncState();
}

class _SettingsRouteVisibilitySyncState
    extends ConsumerState<_SettingsRouteVisibilitySync> {
  TabController? _controller;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final controller = DefaultTabController.of(context);
    if (!identical(controller, _controller)) _controller = controller;
  }

  @override
  void initState() {
    super.initState();
    _syncRouteSection();
  }

  @override
  void didUpdateWidget(covariant _SettingsRouteVisibilitySync oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.section != widget.section ||
        oldWidget.routeVisible != widget.routeVisible ||
        oldWidget.global != widget.global) {
      _syncRouteSection();
      _syncControllerToRoute();
    }
  }

  void _syncRouteSection() {
    if (!widget.routeVisible) return;
    Future<void>.microtask(() {
      if (!mounted || !widget.routeVisible) return;
      ref
          .read(settingsVisibleTabProvider.notifier)
          .select(widget.global ? widget.section.index : -1);
    });
  }

  void _syncControllerToRoute() {
    if (!widget.routeVisible || !widget.global) return;
    final controller = _controller;
    final section = widget.section;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted ||
          !widget.routeVisible ||
          !widget.global ||
          widget.section != section) {
        return;
      }
      if (controller != null && controller.index != section.index) {
        controller.animateTo(section.index);
      }
    });
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

/// Each settings tab subscribes to the smallest projection it can render.
/// The retained settings shell therefore survives catalog/config events and a
/// model click only rebuilds the account tab that displays that catalog.
class _ProvidersSettingsTab extends ConsumerWidget {
  const _ProvidersSettingsTab({required this.routeVisible, this.accountChild});

  final bool routeVisible;
  final Widget? accountChild;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (accountChild case final child?) return child;
    return AccountsConnector(
      visible:
          routeVisible &&
          ref.watch(settingsVisibleTabProvider) ==
              SettingsSection.accounts.index,
    );
  }
}

class _InstructionsSettingsTab extends ConsumerWidget {
  const _InstructionsSettingsTab();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final view = ref.watch(settingsInstructionsViewProvider);
    final commands = ref.read(anyworkClientProvider).settingsCommands;
    return InstructionsTab(
      settings: view.settings,
      onCommand: (command) async {
        await commands.applySettingsField(command);
      },
    );
  }
}

class _GeneralSettingsTab extends ConsumerWidget {
  const _GeneralSettingsTab();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final view = ref.watch(settingsGeneralViewProvider);
    final commands = ref.read(anyworkClientProvider).settingsCommands;
    final webId = view.webSearch.accountId;
    final deepSeekId = view.deepSeekWebSearch.accountId;
    final accounts = webId != null || deepSeekId != null
        ? ref.watch(accountSummariesProvider)
        : null;
    return GeneralTab(
      settings: view.settings,
      webSearch: view.webSearch,
      deepSeekWebSearch: view.deepSeekWebSearch,
      webSearchAccountName: webId == null
          ? null
          : accounts?.account(NativeAccountIdentity(webId))?.name,
      deepSeekAccountName: deepSeekId == null
          ? null
          : accounts?.account(NativeAccountIdentity(deepSeekId))?.name,
      onCommand: (command) async {
        await commands.applySettingsField(command);
      },
      onSaveWebSearch: (changes) async {
        var confirmed = view.webSearch;
        for (final change in changes) {
          confirmed = (await commands.applySettingsField(change)).webSearch;
        }
        return confirmed;
      },
      onDeepSeekSearchChanged: (enabled) async {
        await commands.applySettingsField(
          DeepSeekWebSearchEnabledCommand(enabled),
        );
      },
      onDeepSeekFetchChanged: (enabled) async {
        await commands.applySettingsField(
          DeepSeekWebFetchEnabledCommand(enabled),
        );
      },
    );
  }
}

const _settingsTabs = [
  _SettingsTabInfo(Icons.cloud_outlined, SettingsSection.accounts),
  _SettingsTabInfo(Icons.notes_outlined, SettingsSection.instructions),
  _SettingsTabInfo(Icons.account_tree_outlined, SettingsSection.workModes),
  _SettingsTabInfo(Icons.extension_outlined, SettingsSection.skills),
  _SettingsTabInfo(Icons.groups_outlined, SettingsSection.agents),
  _SettingsTabInfo(Icons.hub_outlined, SettingsSection.mcp),
  _SettingsTabInfo(Icons.code_outlined, SettingsSection.lsp),
  _SettingsTabInfo(Icons.dns_outlined, SettingsSection.ssh),
  _SettingsTabInfo(Icons.query_stats_outlined, SettingsSection.statistics),
  _SettingsTabInfo(Icons.security_outlined, SettingsSection.security),
  _SettingsTabInfo(Icons.tune_outlined, SettingsSection.general),
  _SettingsTabInfo(Icons.smart_toy_outlined, SettingsSection.bots),
];

class _SettingsTabInfo {
  const _SettingsTabInfo(this.icon, this.tab);

  final IconData icon;
  final SettingsSection tab;

  String label(BuildContext context) {
    return switch (tab) {
      SettingsSection.accounts => context.l10n.settingsAccountsTab,
      SettingsSection.instructions => context.l10n.settingsInstructionsTab,
      SettingsSection.workModes => context.l10n.modeEditorTitle,
      SettingsSection.skills => context.l10n.settingsSkillsTab,
      SettingsSection.agents => context.l10n.settingsAgentsTab,
      SettingsSection.mcp => context.l10n.settingsMcpTab,
      SettingsSection.lsp => context.l10n.settingsLspTab,
      SettingsSection.ssh => context.l10n.settingsSshTab,
      SettingsSection.statistics => context.l10n.settingsStatisticsTab,
      SettingsSection.security => context.l10n.settingsSecurityTab,
      SettingsSection.general => context.l10n.settingsGeneralTab,
      SettingsSection.bots => context.l10n.settingsBotsTab,
    };
  }
}

class _SettingsScaffold extends ConsumerWidget {
  const _SettingsScaffold({
    required this.destination,
    required this.routeVisible,
    this.accountChild,
  });

  final SettingsRoute destination;
  final Widget? accountChild;
  final bool routeVisible;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final section = destination.effectiveSection;
    final projectScope = destination.scope == SettingsScope.project;
    final globalVisible = routeVisible && !projectScope;
    final visibleTab = globalVisible ? section.index : -1;
    final directory = ref.watch(projectStoreProvider.select((s) => s.projects));
    final projects =
        [
          for (final project in directory?.values ?? const <StudioProject>[])
            if (!project.isStandalone) project,
        ]..sort((a, b) {
          final byName = a.name.toLowerCase().compareTo(b.name.toLowerCase());
          return byName == 0 ? a.id.compareTo(b.id) : byName;
        });
    final selectedProject = projects
        .where((p) => p.id == destination.projectId)
        .firstOrNull;
    final skillSource = projects
        .where((p) => p.id == destination.skillSourceProjectId)
        .firstOrNull;
    // Session selection is only read on the explicit switch into project scope.
    void selectScope(SettingsScope scope) {
      if (scope == destination.scope) return;
      final chatProjectId =
          scope == SettingsScope.project && destination.projectId == null
          ? ref.read(selectionStoreProvider).selectedProjectId
          : null;
      SettingsRoute(
        scope: scope,
        section: scope == SettingsScope.project ? section.inProject : section,
        projectId:
            destination.projectId ??
            (projects.any((p) => p.id == chatProjectId) ? chatProjectId : null),
        skillSourceProjectId: destination.skillSourceProjectId,
        mcpSshAlias: destination.mcpSshAlias,
      ).go(context);
    }

    void selectProject(String id) => SettingsRoute(
      scope: SettingsScope.project,
      section: section,
      projectId: id,
      skillSourceProjectId: destination.skillSourceProjectId,
      mcpSshAlias: destination.mcpSshAlias,
    ).go(context);

    final views = [
      _ProvidersSettingsTab(
        routeVisible: globalVisible,
        accountChild: accountChild,
      ),
      const _InstructionsSettingsTab(),
      ModeCatalogTab(tabIndex: SettingsSection.workModes.index),
      SkillsTab(
        key: ValueKey(skillSource?.id),
        visible: visibleTab == SettingsSection.skills.index,
        workspaceId: skillSource?.id,
        discoverySource: SettingsProjectSelector(
          key: const ValueKey('settings-skill-source-selector'),
          projects: projects,
          selected: skillSource,
          label: context.l10n.settingsSelectProject,
          onSelected: (id) => SettingsRoute(
            section: SettingsSection.skills,
            projectId: destination.projectId,
            skillSourceProjectId: id,
            mcpSshAlias: destination.mcpSshAlias,
          ).go(context),
        ),
      ),
      AgentsTab(tabIndex: SettingsSection.agents.index),
      McpTab(
        visible: visibleTab == SettingsSection.mcp.index,
        sshAlias: destination.mcpSshAlias,
        onScope: (scope) => SettingsRoute(
          section: SettingsSection.mcp,
          projectId: destination.projectId,
          skillSourceProjectId: destination.skillSourceProjectId,
          mcpSshAlias: switch (scope) {
            SshMcpScope(:final sshAlias) => sshAlias,
            _ => null,
          },
        ).go(context),
      ),
      LspTab(visible: visibleTab == SettingsSection.lsp.index),
      const SshTab(),
      StatisticsConnector(
        visible: visibleTab == SettingsSection.statistics.index,
      ),
      const SecurityTab(),
      const _GeneralSettingsTab(),
      BotsTab(tabIndex: SettingsSection.bots.index),
    ];
    return LayoutBuilder(
      builder: (context, constraints) {
        final compact = constraints.maxWidth < 820;
        // 宽窄只切换**同一个 Flex 的方向**：导航、分隔、TabBarView 的槽位与类型都
        // 不变，所以跨越 820 断点时内容子树（及其 State：未保存草稿、滚动、焦点）
        // 不会被重建。此前 compact/wide 各自 new 一份 TabBarView，会销毁
        // AccountsTab 的编辑现场，与“设置页保留输入”的约定相反。
        return Flex(
          direction: compact ? Axis.vertical : Axis.horizontal,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            ConstrainedBox(
              constraints: BoxConstraints(
                maxHeight: compact
                    ? constraints.maxHeight * 0.65
                    : constraints.maxHeight,
              ),
              child: _SettingsNav(
                compact: compact,
                destination: destination,
                projects: projects,
                project: selectedProject,
                onScope: selectScope,
                onProject: selectProject,
              ),
            ),
            _SettingsNavDivider(
              direction: compact ? Axis.vertical : Axis.horizontal,
            ),
            Expanded(
              child: Stack(
                fit: StackFit.expand,
                children: [
                  Offstage(
                    offstage: projectScope,
                    child: ExcludeFocus(
                      excluding: projectScope,
                      child: TickerMode(
                        enabled: !projectScope,
                        child: TabBarView(
                          physics: const NeverScrollableScrollPhysics(),
                          children: [
                            for (final view in views)
                              _RetainedSettingsTab(child: view),
                          ],
                        ),
                      ),
                    ),
                  ),
                  if (projectScope)
                    _ProjectSettingsContent(
                      section: section,
                      targetId: destination.projectId,
                      directoryLoaded: directory != null,
                      projectsEmpty: projects.isEmpty,
                      project: selectedProject,
                      visible: routeVisible,
                      skillSourceProjectId: destination.skillSourceProjectId,
                    ),
                ],
              ),
            ),
          ],
        );
      },
    );
  }
}

class _ProjectSettingsContent extends ConsumerWidget {
  const _ProjectSettingsContent({
    required this.section,
    required this.targetId,
    required this.directoryLoaded,
    required this.projectsEmpty,
    required this.project,
    required this.visible,
    required this.skillSourceProjectId,
  });

  final SettingsSection section;
  final String? targetId;
  final bool directoryLoaded;
  final bool projectsEmpty;
  final StudioProject? project;
  final bool visible;
  final String? skillSourceProjectId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final target = project;
    if (target == null) {
      if (!directoryLoaded) {
        final sync = ref.watch(
          projectStoreProvider.select((s) => s.projectSync),
        );
        return Center(
          child: sync.errorMessage == null
              ? const CircularProgressIndicator()
              : SettingsObservationStatus<ProjectDirectoryState>(sync: sync),
        );
      }
      return Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(20),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                projectsEmpty
                    ? context.l10n.settingsNoProjects
                    : targetId == null
                    ? context.l10n.settingsSelectProject
                    : context.l10n.settingsProjectUnavailable,
                textAlign: TextAlign.center,
              ),
              if (projectsEmpty) ...[
                const SizedBox(height: 12),
                FilledButton.icon(
                  icon: const Icon(Icons.create_new_folder_outlined),
                  label: Text(context.l10n.sidebarOpenProject),
                  onPressed: () async {
                    final location = GoRouterState.of(context).uri;
                    final opened = await showAddProjectDialog(
                      context,
                      forSettings: true,
                    );
                    if (!context.mounted ||
                        opened == null ||
                        GoRouterState.of(context).uri != location) {
                      return;
                    }
                    SettingsRoute(
                      scope: SettingsScope.project,
                      section: section,
                      projectId: opened.id,
                    ).go(context);
                  },
                ),
              ],
            ],
          ),
        ),
      );
    }
    return KeyedSubtree(
      key: ValueKey((target.id, target.sshAlias)),
      child: switch (section.inProject) {
        SettingsSection.skills => SkillsTab(
          visible: visible,
          workspaceId: target.id,
          onManage: () => SettingsRoute(
            section: SettingsSection.skills,
            projectId: target.id,
            skillSourceProjectId: target.id,
          ).go(context),
        ),
        SettingsSection.mcp => ProjectMcpTab(
          scope: switch (target.sshAlias) {
            final alias? => McpScope.ssh(sshAlias: alias),
            null => const McpScope.host(),
          },
          visible: visible,
          onManage: () => SettingsRoute(
            section: SettingsSection.mcp,
            projectId: target.id,
            mcpSshAlias: target.sshAlias,
            skillSourceProjectId: skillSourceProjectId,
          ).go(context),
        ),
        _ => LspTab(visible: visible, project: target),
      },
    );
  }
}

/// 导航与内容之间的 1px 分隔。
///
/// 保持**同一个 widget 类型与槽位**，只按当前 Flex 轴切换尺寸（横向布局是左侧竖线，
/// 纵向布局是底部横线）。用两种不同 widget 替换同一槽位会连同内容子树一起重建。
class _SettingsNavDivider extends StatelessWidget {
  const _SettingsNavDivider({required this.direction});

  final Axis direction;

  @override
  Widget build(BuildContext context) {
    final color = context.colors.outlineVariant;
    return direction == Axis.vertical
        // 紧凑模式的导航自带底部描边：这里只保留 1px 槽位，不叠加第二条线。
        ? const SizedBox(height: 1)
        : SizedBox(width: 1, child: ColoredBox(color: color));
  }
}

const _settingsNavGroups = [
  [
    SettingsSection.accounts,
    SettingsSection.agents,
    SettingsSection.instructions,
    SettingsSection.workModes,
  ],
  [
    SettingsSection.skills,
    SettingsSection.mcp,
    SettingsSection.lsp,
    SettingsSection.ssh,
  ],
  [
    SettingsSection.general,
    SettingsSection.statistics,
    SettingsSection.security,
    SettingsSection.bots,
  ],
];

String _settingsGroupLabel(BuildContext context, int group) => switch (group) {
  0 => context.l10n.settingsModelsGroup,
  1 => context.l10n.settingsExtensionsGroup,
  _ => context.l10n.settingsPreferencesGroup,
};

class _SettingsNav extends StatefulWidget {
  const _SettingsNav({
    required this.compact,
    required this.destination,
    required this.projects,
    required this.project,
    required this.onScope,
    required this.onProject,
  });

  final bool compact;
  final SettingsRoute destination;
  final List<StudioProject> projects;
  final StudioProject? project;
  final ValueChanged<SettingsScope> onScope;
  final ValueChanged<String> onProject;

  SettingsSection get section => destination.effectiveSection;
  bool get projectScope => destination.scope == SettingsScope.project;

  @override
  State<_SettingsNav> createState() => _SettingsNavState();
}

class _SettingsNavState extends State<_SettingsNav> {
  final _scroll = ScrollController();
  final _itemKeys = [for (final _ in _settingsTabs) GlobalKey()];
  Size? _viewport;
  double? _textScale;
  bool _revealScheduled = false;

  @override
  void didUpdateWidget(covariant _SettingsNav oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.section != widget.section ||
        oldWidget.compact != widget.compact ||
        oldWidget.projectScope != widget.projectScope) {
      _revealSelection();
    }
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  void _select(SettingsSection section) {
    if (!mounted || section == widget.section) return;
    final destination = widget.destination;
    if (widget.projectScope && section.inProject != section) return;
    SettingsRoute(
      section: section,
      scope: destination.scope,
      projectId: destination.projectId,
      skillSourceProjectId: destination.skillSourceProjectId,
      mcpSshAlias: destination.mcpSshAlias,
    ).go(context);
  }

  void _revealSelection() {
    if (_revealScheduled) return;
    _revealScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _revealScheduled = false;
      if (!mounted || widget.compact || !_scroll.hasClients) return;
      final item = _itemKeys[widget.section.index].currentContext;
      if (item == null) return;
      // Reveal only after a route or geometry change. Ordinary rebuilds and
      // manual scrolling must not pull the reader back to the selected item.
      final object = item.findRenderObject();
      if (object == null) return;
      _scroll.position.ensureVisible(
        object,
        alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
      );
      _scroll.position.ensureVisible(
        object,
        alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtStart,
      );
    });
  }

  @override
  Widget build(BuildContext context) => Material(
    color: context.colors.surfaceContainer,
    child: widget.compact ? _buildMenuBar() : _buildSidebar(),
  );

  Widget _buildMenuBar() => SingleChildScrollView(
    primary: false,
    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            const _SettingsBackButton(),
            const SizedBox(width: 8),
            Expanded(child: _buildScopeSegments()),
          ],
        ),
        const SizedBox(height: 4),
        if (widget.projectScope) _buildProjectSelector(),
        _buildSectionMenu(),
      ],
    ),
  );

  Widget _buildSectionMenu() => PopupMenuButton<SettingsSection>(
    key: const ValueKey('settings-section-menu'),
    constraints: const BoxConstraints(minWidth: 260, maxWidth: 380),
    initialValue: widget.section,
    requestFocus: true,
    tooltip: _settingsTabs[widget.section.index].label(context),
    itemBuilder: _menuEntries,
    child: Padding(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      child: Row(
        children: [
          Icon(_settingsTabs[widget.section.index].icon, size: 18),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              _settingsTabs[widget.section.index].label(context),
              style: context.text.labelLarge,
            ),
          ),
          const SizedBox(width: 8),
          const Icon(Icons.expand_more, size: 18),
        ],
      ),
    ),
  );

  Widget _buildScopeSegments() => SegmentedButton<SettingsScope>(
    key: const ValueKey('settings-scope'),
    showSelectedIcon: false,
    segments: [
      ButtonSegment(
        value: SettingsScope.global,
        label: Text(context.l10n.settingsScopeGlobal),
      ),
      ButtonSegment(
        value: SettingsScope.project,
        label: Text(context.l10n.settingsScopeProject),
      ),
    ],
    selected: {widget.destination.scope},
    onSelectionChanged: (scopes) => widget.onScope(scopes.single),
    style: SegmentedButton.styleFrom(
      visualDensity: VisualDensity.compact,
      minimumSize: const Size(0, 36),
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 8),
      selectedBackgroundColor: context.colors.secondaryContainer,
      selectedForegroundColor: context.colors.onSecondaryContainer,
      side: BorderSide(color: context.colors.outlineVariant),
    ),
  );

  Widget _buildProjectSelector() => SettingsProjectSelector(
    key: const ValueKey('settings-project-selector'),
    projects: widget.projects,
    selected: widget.project,
    label: context.l10n.settingsSelectProject,
    onSelected: widget.onProject,
  );

  List<PopupMenuEntry<SettingsSection>> _menuEntries(BuildContext context) => [
    if (widget.projectScope)
      for (final section in SettingsSection.projectSections)
        _buildMenuItem(section.index)
    else
      for (var group = 0; group < _settingsNavGroups.length; group++) ...[
        PopupMenuItem<SettingsSection>(
          enabled: false,
          child: Text(
            _settingsGroupLabel(context, group),
            style: context.text.labelSmall,
          ),
        ),
        for (final tab in _settingsNavGroups[group]) _buildMenuItem(tab.index),
      ],
  ];

  PopupMenuItem<SettingsSection> _buildMenuItem(int index) {
    final tab = _settingsTabs[index];
    final selected = widget.section.index == index;
    return PopupMenuItem<SettingsSection>(
      key: StudioDriverKeys.settingsTab(tab.tab.name),
      value: tab.tab,
      // The nav owner survives a breakpoint change even if the popup's
      // anchor is removed. The existing open menu can still commit a route.
      onTap: () => _select(tab.tab),
      child: Builder(
        builder: (context) => _buildMenuLabel(context, tab, selected),
      ),
    );
  }

  Widget _buildMenuLabel(
    BuildContext context,
    _SettingsTabInfo tab,
    bool selected,
  ) {
    final focused = Focus.of(context).hasFocus;
    // initialValue highlights the item with a ColoredBox above the menu's
    // Material. Paint the focus outline in the content so it remains visible.
    return Semantics(
      selected: selected,
      child: DecoratedBox(
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(StudioRadii.sm),
          border: Border.all(
            color: focused ? context.colors.primary : Colors.transparent,
            width: 2,
          ),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
          child: Row(
            children: [
              SizedBox(
                width: 18,
                child: selected ? const Icon(Icons.check, size: 18) : null,
              ),
              const SizedBox(width: 10),
              Expanded(child: Text(tab.label(context))),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildSidebar() => SizedBox(
    width: StudioLayout.settingsNavigationWidth,
    child: LayoutBuilder(
      builder: (context, constraints) {
        final textScale = MediaQuery.textScalerOf(context).scale(16) / 16;
        final compactBack = constraints.maxHeight < 240 * textScale;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (compactBack)
              SizedBox(
                height: (constraints.maxHeight / 2).clamp(0, 56).toDouble(),
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Row(
                    children: [
                      const _SettingsBackButton(),
                      const SizedBox(width: 4),
                      Expanded(child: _buildScopeSegments()),
                    ],
                  ),
                ),
              )
            else
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Row(
                      children: [
                        const _SettingsBackButton(),
                        const SizedBox(width: 8),
                        Expanded(
                          child: Text(
                            context.l10n.sidebarSettings,
                            style: context.text.titleLarge,
                          ),
                        ),
                      ],
                    ),
                    const SizedBox(height: 8),
                    _buildScopeSegments(),
                    if (widget.projectScope) ...[
                      const SizedBox(height: 8),
                      _buildProjectSelector(),
                    ],
                  ],
                ),
              ),
            Expanded(
              child: LayoutBuilder(
                builder: (context, bounds) => _buildSidebarDirectory(
                  context,
                  bounds,
                  showProjectSelector: compactBack && widget.projectScope,
                ),
              ),
            ),
          ],
        );
      },
    ),
  );

  Widget _buildSidebarDirectory(
    BuildContext context,
    BoxConstraints constraints, {
    required bool showProjectSelector,
  }) {
    final viewport = constraints.biggest;
    final textScale = MediaQuery.textScalerOf(context).scale(16) / 16;
    if (_viewport != viewport || _textScale != textScale) {
      _viewport = viewport;
      _textScale = textScale;
      _revealSelection();
    }
    return SingleChildScrollView(
      key: const ValueKey('settings-navigation-scroll'),
      controller: _scroll,
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (showProjectSelector) ...[
            _buildProjectSelector(),
            const SizedBox(height: 8),
          ],
          if (widget.projectScope)
            for (final section in SettingsSection.projectSections)
              _buildSidebarItem(section.index)
          else
            for (var group = 0; group < _settingsNavGroups.length; group++) ...[
              _SettingsNavGroupLabel(_settingsGroupLabel(context, group)),
              for (final tab in _settingsNavGroups[group])
                _buildSidebarItem(tab.index),
            ],
        ],
      ),
    );
  }

  Widget _buildSidebarItem(int index) => KeyedSubtree(
    key: _itemKeys[index],
    child: _SettingsNavItem(
      tab: _settingsTabs[index],
      selected: widget.section.index == index,
      onTap: () => _select(_settingsTabs[index].tab),
    ),
  );
}

class _SettingsBackButton extends StatelessWidget {
  const _SettingsBackButton();

  @override
  Widget build(BuildContext context) => IconButton(
    key: StudioDriverKeys.settingsBack,
    tooltip: context.l10n.settingsBackToChat,
    onPressed: () => const StudioRoute().go(context),
    visualDensity: VisualDensity.standard,
    style: IconButton.styleFrom(
      minimumSize: const Size.square(kMinInteractiveDimension),
    ),
    iconSize: 24,
    icon: const BackButtonIcon(),
  );
}

class _SettingsNavGroupLabel extends StatelessWidget {
  const _SettingsNavGroupLabel(this.label);

  final String label;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(10, 14, 10, 6),
      child: Text(
        label,
        style: context.text.labelSmall?.copyWith(
          color: context.colors.onSurfaceVariant,
          fontWeight: FontWeight.w700,
          letterSpacing: 0,
        ),
      ),
    );
  }
}

class _SettingsNavItem extends StatelessWidget {
  const _SettingsNavItem({
    required this.tab,
    required this.selected,
    required this.onTap,
  });

  final _SettingsTabInfo tab;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final foreground = selected
        ? context.colors.onPrimaryContainer
        : context.colors.onSurfaceVariant;
    final label = tab.label(context);
    return Semantics(
      selected: selected,
      child: Padding(
        padding: const EdgeInsets.only(bottom: 6),
        child: Material(
          color: selected
              ? context.colors.surfaceContainerHigh
              : Colors.transparent,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(StudioRadii.sm),
          ),
          child: StudioSelectionMarker(
            selected: selected,
            child: InkWell(
              key: StudioDriverKeys.settingsTab(tab.tab.name),
              borderRadius: BorderRadius.circular(StudioRadii.sm),
              onTap: onTap,
              child: Padding(
                padding: const EdgeInsets.all(10),
                child: Row(
                  children: [
                    Icon(tab.icon, size: 18, color: foreground),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Text(
                        label,
                        style: context.text.labelMedium?.copyWith(
                          color: foreground,
                          fontWeight: selected
                              ? FontWeight.w600
                              : FontWeight.w500,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Keep an already visited settings page alive so changing tabs does not discard
/// editor text, search results or scroll position. Unvisited tabs remain lazy.
class _RetainedSettingsTab extends StatefulWidget {
  const _RetainedSettingsTab({required this.child});
  final Widget child;
  @override
  State<_RetainedSettingsTab> createState() => _RetainedSettingsTabState();
}

class _RetainedSettingsTabState extends State<_RetainedSettingsTab>
    with AutomaticKeepAliveClientMixin {
  @override
  bool get wantKeepAlive => true;
  @override
  Widget build(BuildContext context) {
    super.build(context);
    return widget.child;
  }
}
