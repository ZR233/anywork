import 'dart:async';
import 'dart:ui' show PointerDeviceKind;

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../shared/host_app_artwork.dart';
import '../../../shared/studio_badges.dart';
import '../../../shared/studio_driver_keys.dart';
import '../../../shared/studio_hover_detail.dart';
import '../../../shared/widgets/studio_menu_button.dart';
import '../recovery_issue_indicator.dart';
import 'sidebar_models.dart';

part 'sidebar_header.dart';
part 'sidebar_rows.dart';
part 'sidebar_tiles.dart';
part 'sidebar_menus.dart';
part 'sidebar_footer.dart';
part 'sidebar_thread_status.dart';
part 'sidebar_detail_overlay.dart';

/// Production sidebar. Its State is the only owner of local interaction state.
///
/// No Client, provider, router or native plugin is reachable from this library.
class StudioSidebar extends StatefulWidget {
  const StudioSidebar({
    super.key,
    required this.data,
    required this.workspaceGroupsBuilder,
    required this.projectStructureBuilder,
    required this.threadBuilder,
    required this.onNewSession,
    required this.onAddProject,
    required this.onSelectProject,
    required this.onNewProjectSession,
    required this.onSelectThread,
    required this.onProjectAction,
    required this.onThreadAction,
    required this.onSettings,
    this.onClose,
    this.footerBuilder,
  });

  final SidebarData data;
  final Widget Function(
    SidebarQuerySelection selection,
    Widget Function(List<String> workspaceIds) builder,
    VoidCallback onPageChanged,
  )
  workspaceGroupsBuilder;
  final Widget Function(
    BuildContext context,
    String projectId,
    SidebarQuerySelection selection,
    Widget empty,
    Widget Function(StudioProject project, SidebarProjectStructure structure)
    builder,
  )
  projectStructureBuilder;
  final Widget Function(
    BuildContext context,
    StudioProject project,
    String threadId,
    bool touchMode,
    bool archived,
    ValueChanged<SessionDirectoryRow> onSelect,
    void Function(SessionDirectoryRow row, SidebarThreadAction action) onAction,
  )
  threadBuilder;
  final VoidCallback? onNewSession;
  final VoidCallback? onAddProject;
  final ValueChanged<StudioProject> onSelectProject;
  final ValueChanged<StudioProject> onNewProjectSession;
  final ValueChanged<SessionDirectoryRow> onSelectThread;
  final void Function(StudioProject project, SidebarProjectAction action)
  onProjectAction;
  final void Function(
    StudioProject project,
    SessionDirectoryRow row,
    SidebarThreadAction action,
    VoidCallback? showActiveSessions,
  )
  onThreadAction;
  final VoidCallback? onSettings;
  final VoidCallback? onClose;
  final Widget Function({
    required bool archived,
    required VoidCallback onToggleArchived,
    required VoidCallback? onSettings,
  })?
  footerBuilder;

  @override
  State<StudioSidebar> createState() => _StudioSidebarState();
}

class _StudioSidebarState extends State<StudioSidebar> {
  final _search = TextEditingController();
  final _scroll = ScrollController();
  final _projectKeys = <String, GlobalKey>{};
  final _expanded = <String>{};
  DirectoryFilter _filter = DirectoryFilter.all;
  bool _archived = false;
  bool _touchInput = false;
  Timer? _searchDebounce;
  String _querySearch = '';

  bool get _filtered =>
      _querySearch.trim().isNotEmpty ||
      _filter != DirectoryFilter.all ||
      _archived;

  SidebarQuerySelection get _selection => SidebarQuerySelection(
    search: _querySearch,
    filter: _filter,
    archived: _archived,
    expandedProjectIds: _expanded,
  );

  void _scrollToStart() {
    if (_scroll.hasClients) _scroll.jumpTo(0);
  }

  @override
  void initState() {
    super.initState();
    if (widget.data.selectedProjectId case final id?) _expanded.add(id);
  }

  @override
  void didUpdateWidget(StudioSidebar oldWidget) {
    super.didUpdateWidget(oldWidget);
    final id = widget.data.selectedProjectId;
    _projectKeys.removeWhere((id, _) => !widget.data.projectIds.contains(id));
    _expanded.retainAll(widget.data.projectIds);
    if (oldWidget.data.selectedProjectId != id && id != null) {
      _expanded.add(id);
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || widget.data.selectedProjectId != id) return;
        final target = _projectKeys[id]?.currentContext;
        if (target != null) Scrollable.ensureVisible(target, alignment: .1);
      });
    }
  }

  void _change(VoidCallback update) {
    _searchDebounce?.cancel();
    setState(() {
      update();
      _querySearch = _search.text;
    });
  }

  void _changeSearch() {
    _searchDebounce?.cancel();
    _searchDebounce = Timer(const Duration(milliseconds: 200), () {
      if (!mounted) return;
      setState(() => _querySearch = _search.text);
      _scrollToStart();
    });
  }

  void _showActiveSessions() {
    if (mounted && _archived) _change(() => _archived = false);
  }

  @override
  void dispose() {
    _searchDebounce?.cancel();
    _search.dispose();
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final data = widget.data;
    final standalone = data.standaloneProjectId;
    final pinned = <String>[];
    final ordinary = <String>[];
    for (final id in data.projectIds) {
      if (id == standalone) continue;
      (data.pinnedProjectIds.contains(id) ? pinned : ordinary).add(id);
    }
    return Listener(
      onPointerDown: (event) {
        final touch =
            event.kind == PointerDeviceKind.touch ||
            event.kind == PointerDeviceKind.stylus;
        if (touch != _touchInput) setState(() => _touchInput = touch);
      },
      onPointerHover: (_) {
        if (_touchInput) setState(() => _touchInput = false);
      },
      child: Material(
        key: StudioDriverKeys.sidebar,
        color: context.colors.surfaceContainerLow,
        child: SafeArea(
          child: Column(
            children: [
              SidebarHeader(
                searchController: _search,
                filter: _filter,
                touchMode: _touchInput,
                preparing: data.preparing,
                onNewSession: widget.onNewSession,
                onSearchChanged: (_) => _changeSearch(),
                onClearSearch: () => _change(_search.clear),
                onFilterChanged: (filter) => _change(() => _filter = filter),
              ),
              if (data.preparationError case final error?)
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  child: Text(
                    context.l10n.sidebarStandalonePrepareFailed(error),
                    style: TextStyle(color: context.colors.error),
                  ),
                ),
              Expanded(
                child: CustomScrollView(
                  key: const ValueKey('sidebar-project-tree'),
                  scrollCacheExtent: const ScrollCacheExtent.pixels(160),
                  controller: _scroll,
                  slivers: [
                    SliverPadding(
                      padding: const EdgeInsets.symmetric(horizontal: 10),
                      sliver: SliverMainAxisGroup(
                        slivers: [
                          SliverToBoxAdapter(
                            child: SidebarSectionHeading(
                              title: _archived
                                  ? context.l10n.sidebarArchived
                                  : context.l10n.sidebarProjects,
                              action: TextButton.icon(
                                key: StudioDriverKeys.openProject,
                                onPressed: widget.onAddProject,
                                icon: const Icon(Icons.add, size: 16),
                                label: Text(context.l10n.sidebarAddProject),
                                style: TextButton.styleFrom(
                                  foregroundColor:
                                      context.colors.onSurfaceVariant,
                                  minimumSize: Size(0, _touchInput ? 44 : 30),
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 6,
                                  ),
                                  visualDensity: VisualDensity.standard,
                                  tapTargetSize:
                                      MaterialTapTargetSize.shrinkWrap,
                                  textStyle: context.text.labelMedium,
                                  shape: RoundedRectangleBorder(
                                    borderRadius: BorderRadius.circular(
                                      StudioRadii.sm,
                                    ),
                                  ),
                                ),
                              ),
                              trailing: widget.onClose == null
                                  ? null
                                  : _tileIconButton(
                                      key: const ValueKey('sidebar-close'),
                                      tooltip: MaterialLocalizations.of(context)
                                          .closeButtonLabel,
                                      icon: Icons.close,
                                      minTarget: _touchInput ? 44 : 32,
                                      onPressed: widget.onClose,
                                    ),
                            ),
                          ),
                          if (_filtered)
                            widget.workspaceGroupsBuilder(_selection, (
                              matches,
                            ) {
                              final allowed = matches.toSet();
                              return _projectGroup([
                                for (final id in [...pinned, ...ordinary])
                                  if (allowed.contains(id)) id,
                              ]);
                            }, _scrollToStart)
                          else
                            _projectGroup([...pinned, ...ordinary]),
                          const SliverToBoxAdapter(child: Divider(height: 20)),
                          SliverMainAxisGroup(
                            key: StudioDriverKeys.nonProjectSessionsArea,
                            slivers: [
                              SliverToBoxAdapter(
                                child: SidebarSectionHeading(
                                  title: context.l10n.sidebarStandaloneSessions,
                                  action: _tileIconButton(
                                    key: const ValueKey(
                                      'sidebar-new-standalone',
                                    ),
                                    tooltip: context
                                        .l10n
                                        .sidebarNewStandaloneSession,
                                    icon: Icons.add,
                                    minTarget: _touchInput ? 44 : 32,
                                    onPressed: widget.onNewSession,
                                  ),
                                ),
                              ),
                              if (standalone != null)
                                _projectStructure(standalone, _threads)
                              else
                                SliverToBoxAdapter(
                                  child: Padding(
                                    padding: EdgeInsets.fromLTRB(
                                      _touchInput ? 66 : 50,
                                      8,
                                      12,
                                      8,
                                    ),
                                    child: Text(
                                      _filtered
                                          ? context.l10n.sidebarNoResults
                                          : context.l10n.sidebarStandaloneEmpty,
                                      style: context.text.bodySmall,
                                    ),
                                  ),
                                ),
                            ],
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
              widget.footerBuilder?.call(
                    archived: _archived,
                    onToggleArchived: () =>
                        _change(() => _archived = !_archived),
                    onSettings: widget.onSettings,
                  ) ??
                  SidebarFooter(
                    archived: _archived,
                    onToggleArchived: () =>
                        _change(() => _archived = !_archived),
                    onSettings: widget.onSettings,
                  ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _projectGroup(List<String> ids) => ids.isEmpty
      ? SliverToBoxAdapter(
          child: Padding(
            padding: const EdgeInsets.all(12),
            child: Text(context.l10n.sidebarNoResults),
          ),
        )
      : SliverMainAxisGroup(slivers: _projectSlivers(ids).toList());

  Iterable<Widget> _projectSlivers(List<String> ids) sync* {
    var collapsed = <String>[];
    for (final id in ids) {
      if (_filtered || _expanded.contains(id)) {
        if (collapsed.isNotEmpty) yield _collapsedProjects(collapsed);
        collapsed = <String>[];
        yield _projectStructure(id, (project, structure) {
          if (!_showProject(project, structure)) {
            return const SliverToBoxAdapter();
          }
          return SliverMainAxisGroup(
            slivers: [
              SliverToBoxAdapter(
                child: _projectHeader(project, structure, expanded: true),
              ),
              _threads(project, structure),
            ],
          );
        });
      } else {
        collapsed.add(id);
      }
    }
    if (collapsed.isNotEmpty) yield _collapsedProjects(collapsed);
  }

  Widget _collapsedProjects(List<String> ids) => SliverList.builder(
    addAutomaticKeepAlives: false,
    itemCount: ids.length,
    itemBuilder: (context, index) => _projectStructure(
      ids[index],
      (project, structure) =>
          _projectHeader(project, structure, expanded: false),
      empty: const SizedBox(height: 36),
    ),
  );

  Widget _projectHeader(
    StudioProject project,
    SidebarProjectStructure structure, {
    required bool expanded,
  }) => Padding(
    padding: const EdgeInsets.only(bottom: 4),
    child: KeyedSubtree(
      key: _projectKeys.putIfAbsent(project.id, GlobalKey.new),
      child: SidebarProjectRow(
        project: project,
        selected:
            widget.data.selectedProjectId == project.id &&
            !widget.data.hasSelectedThread,
        expanded: expanded,
        pinned: widget.data.pinnedProjectIds.contains(project.id),
        touchMode: _touchInput,
        recoveryIssue: structure.recoveryIssue,
        onToggle: () => _change(() {
          if (!_expanded.remove(project.id)) _expanded.add(project.id);
        }),
        onSelect: () => widget.onSelectProject(project),
        onNewSession: () => widget.onNewProjectSession(project),
        onAction: (action) => widget.onProjectAction(project, action),
      ),
    ),
  );

  Widget _projectStructure(
    String projectId,
    Widget Function(StudioProject, SidebarProjectStructure) builder, {
    Widget empty = const SliverToBoxAdapter(),
  }) => widget.projectStructureBuilder(
    context,
    projectId,
    _selection,
    empty,
    builder,
  );

  bool _showProject(StudioProject project, SidebarProjectStructure structure) {
    final window = structure.window;
    final pinned = structure.pinnedWindow;
    if (!_filtered ||
        !window.loaded ||
        window.loading ||
        window.error != null ||
        window.threadIds.isNotEmpty ||
        (pinned != null &&
            (!pinned.loaded ||
                pinned.loading ||
                pinned.error != null ||
                pinned.threadIds.isNotEmpty))) {
      return true;
    }
    return !_archived &&
        _filter == DirectoryFilter.all &&
        '${project.name} ${project.path}'.toLowerCase().contains(
          _querySearch.trim().toLowerCase(),
        );
  }

  Widget _threads(StudioProject project, SidebarProjectStructure structure) {
    final window = structure.window;
    final pinnedWindow = structure.pinnedWindow;
    final pinnedIds = pinnedWindow?.threadIds ?? const <String>[];
    final showOrdinaryEmpty =
        pinnedWindow == null ||
        (pinnedWindow.loaded && pinnedWindow.threadIds.isEmpty);
    final rows = <String?>[
      // A multi-delegate viewport lays out the first child of every delegate
      // to estimate extent. Keep that probe free of row metadata demand.
      null,
      ...pinnedIds,
      if (pinnedWindow != null) null,
      ...window.threadIds,
      null,
    ];
    final indexes = {
      for (final (index, id) in rows.indexed)
        if (id != null) ValueKey('sidebar-thread-$id'): index,
    };
    final guideLeft = _touchInput ? 22.0 : 14.0;
    final rowIndent = _touchInput ? 14.0 : 6.0;
    return SliverList.builder(
      addAutomaticKeepAlives: false,
      itemCount: rows.length,
      findChildIndexCallback: (key) => indexes[key],
      itemBuilder: (context, index) {
        if (index == 0) return const SizedBox.shrink();
        final threadId = rows[index];
        final child = threadId != null
            ? widget.threadBuilder(
                context,
                project,
                threadId,
                _touchInput,
                _archived,
                widget.onSelectThread,
                (row, action) => widget.onThreadAction(
                  project,
                  row,
                  action,
                  _archived ? _showActiveSessions : null,
                ),
              )
            : index == rows.length - 1
            ? SidebarPageStatus(
                workspaceId: project.id,
                window: window,
                filtered: _filtered,
                standalone: project.isStandalone,
                showEmpty: showOrdinaryEmpty,
                onRetry: structure.onRetry,
                onMore: structure.onLoadPage,
                onFirst: structure.onFirstPage,
              )
            : SidebarPageStatus(
                workspaceId: project.id,
                window: pinnedWindow!,
                keyPrefix: 'sidebar-pinned',
                showEmpty: false,
                onRetry: structure.onRetryPinned,
              );
        return Padding(
          key: threadId == null ? null : ValueKey('sidebar-thread-$threadId'),
          padding: EdgeInsets.only(left: guideLeft),
          child: DecoratedBox(
            decoration: BoxDecoration(
              border: project.isStandalone
                  ? null
                  : Border(
                      left: BorderSide(color: context.colors.outlineVariant),
                    ),
            ),
            child: Padding(
              padding: EdgeInsets.only(left: rowIndent),
              child: threadId == null
                  ? child
                  : ConstrainedBox(
                      // A pending metadata response occupies the same space as
                      // a normal row. A thin progress bar would otherwise make
                      // the lazy viewport request many offscreen rows at once.
                      constraints: BoxConstraints(
                        minHeight: _touchInput ? 48 : 34,
                      ),
                      child: child,
                    ),
            ),
          ),
        );
      },
    );
  }
}
