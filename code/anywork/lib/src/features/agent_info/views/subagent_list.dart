import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../shared/studio_driver_keys.dart';
import '../models/subagent_list_data.dart';
import '../models/agent_info_view_data.dart';
import '../widgets/subagent_cat.dart';
import '../widgets/subagent_row.dart';

typedef MemberOverviewBuilder = Widget Function(AgentInfoViewData? details);

typedef ChildDetailsBuilder = Widget Function(
  SubagentRowData row,
  MemberOverviewBuilder overview,
);

/// 行构建包装：生产装配层可按成员补齐只读事实（当前只有 ACP 对端上报模型）。
///
/// 预览与组件测试不提供包装，行内因此不会访问 Client。
typedef SubagentRowBuilder = Widget Function(
  SubagentRowData row,
  Widget Function(String? model) buildRow,
);

/// The sidebar shows either a directory or one agent. Unmounting the details
/// releases their observations. The directory keeps its own scroll position.
class SubagentList extends StatefulWidget {
  const SubagentList({
    required this.data,
    required this.currentDetails,
    required this.childDetails,
    required this.onOpen,
    this.controls,
    this.onShowingDetails,
    this.rowBuilder,
    super.key,
  });

  final Widget currentDetails;
  final ChildDetailsBuilder childDetails;

  final SubagentListData data;

  /// 进入该成员会话（整行点击与详情内的「打开会话」共用）。
  final ValueChanged<String> onOpen;
  final AgentRowControls Function(SubagentRowData)? controls;

  /// 目录与成员详情互斥；外部据此区分「列表可见」与「成员详情」。
  ///
  /// 只做通知，不触发外部重建：外部在用户下一次操作时读取最新值。
  final ValueChanged<bool>? onShowingDetails;

  /// 生产装配层提供的行包装；缺失时直接渲染行，不补任何只读事实。
  final SubagentRowBuilder? rowBuilder;

  @override
  State<SubagentList> createState() => _SubagentListState();
}

class _SubagentListState extends State<SubagentList> {
  final _clock = CatClock();
  final _stream = const ExactAssetImage(
    'assets/subagents/cats.png',
    package: 'anywork',
  ).resolve(ImageConfiguration.empty);
  late final _listener = ImageStreamListener(_loaded);
  ImageInfo? _sheet;
  bool _showClosed = false;
  final _scrollPosition = PageStorageBucket();

  String? _selectedId;

  SubagentRowData? get _selected {
    final id = _selectedId;
    if (id == null) return null;
    return widget.data.members
        .followedBy(widget.data.closed)
        .where((row) => row.threadId == id)
        .firstOrNull;
  }

  @override
  void initState() {
    super.initState();
    _stream.addListener(_listener);
    widget.onShowingDetails?.call(false);
  }

  void _loaded(ImageInfo image, bool synchronous) {
    _sheet?.dispose();
    setState(() => _sheet = image);
  }

  @override
  void didUpdateWidget(SubagentList oldWidget) {
    super.didUpdateWidget(oldWidget);
    // 成员消失后回到目录；此处紧跟本轮重建，不额外请求重建。
    if (_selectedId != null && _selected == null) {
      _selectedId = null;
      widget.onShowingDetails?.call(false);
    }
  }

  void _showDetails(String threadId) {
    setState(() => _selectedId = threadId);
    widget.onShowingDetails?.call(true);
  }

  void _showList() {
    setState(() => _selectedId = null);
    widget.onShowingDetails?.call(false);
  }

  @override
  void dispose() {
    _stream.removeListener(_listener);
    _sheet?.dispose();
    _clock.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final data = widget.data;
    final selected = _selected;
    final allowMotion =
        TickerMode.valuesOf(context).enabled &&
        !MediaQuery.disableAnimationsOf(context);
    final clock = allowMotion ? _clock : null;
    if (selected != null) {
      return _details(context, selected, clock);
    }
    final root = data.members.firstOrNull;
    final hasRoot = root != null && root.root;
    final children = hasRoot ? data.members.sublist(1) : data.members;
    final count = children.length + data.closed.length;
    return Material(
      key: StudioDriverKeys.agentInfoPanel,
      color: context.colors.surface,
      child: PageStorage(
        bucket: _scrollPosition,
        child: CustomScrollView(
          key: const PageStorageKey('members'),
          scrollCacheExtent: const ScrollCacheExtent.pixels(0),
          slivers: [
            if (hasRoot) SliverToBoxAdapter(child: _row(root, clock)),
            if (hasRoot && count > 0)
              SliverToBoxAdapter(
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(16, 10, 16, 4),
                  child: Row(
                    spacing: 10,
                    children: [
                      Text(
                        '${context.l10n.agentInfoSubagents} · $count',
                        style: context.text.labelMedium?.copyWith(
                          color: context.colors.onSurfaceVariant,
                        ),
                      ),
                      Expanded(
                        child: Divider(color: context.colors.outlineVariant),
                      ),
                    ],
                  ),
                ),
              ),
            if (children.isNotEmpty) _rows(children, clock),
            if (data.closed.isNotEmpty) ...[
              SliverToBoxAdapter(child: _closedGroup(context)),
              if (_showClosed) _rows(data.closed, null),
            ],
          ],
        ),
      ),
    );
  }

  Widget _details(
    BuildContext context,
    SubagentRowData selected,
    CatClock? clock,
  ) => Material(
    color: context.colors.surface,
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
          child: Wrap(
            alignment: WrapAlignment.spaceBetween,
            children: [
              TextButton.icon(
                onPressed: _showList,
                icon: const Icon(Icons.arrow_back, size: 16),
                label: Text(context.l10n.agentInfoBackToList),
              ),
              if (!selected.current &&
                  widget.controls?.call(selected).blocked != true)
                TextButton.icon(
                  onPressed: () => widget.onOpen(selected.threadId),
                  label: Text(context.l10n.threadOpenAction),
                  icon: const Icon(Icons.arrow_forward, size: 16),
                  iconAlignment: IconAlignment.end,
                ),
            ],
          ),
        ),
        Divider(height: 1, color: context.colors.outlineVariant),
        Expanded(
          child: selected.current
              ? widget.currentDetails
              : widget.childDetails(
                  selected,
                  (details) => SubagentOverview(
                    // ACP 详情已有执行状态，Native 详情的徽标只表示快照来源。
                    showStatus:
                        details is! AcpAgentInfoViewData ||
                        selected.status == SubagentStatus.closeRequested,
                    showTask: !selected.root && selected.task != details?.name,
                    data: selected,
                    clock: clock,
                    sheet: _sheet?.image,
                  ),
                ),
        ),
      ],
    ),
  );

  Widget _rows(List<SubagentRowData> rows, CatClock? clock) {
    final indices = {
      for (final (index, row) in rows.indexed) ValueKey(row.threadId): index,
    };
    return SliverList.builder(
      itemCount: rows.length,
      findChildIndexCallback: (key) => indices[key],
      itemBuilder: (_, index) => _row(rows[index], clock),
    );
  }

  Widget _row(SubagentRowData row, CatClock? clock) {
    Widget buildRow(String? model) => SubagentRow(
      key: ValueKey(row.threadId),
      data: row,
      controls: widget.controls?.call(row),
      onEnter: () => widget.onOpen(row.threadId),
      onDetails: () => _showDetails(row.threadId),
      clock: clock,
      sheet: _sheet?.image,
      model: model,
    );
    final builder = widget.rowBuilder;
    return builder == null ? buildRow(null) : builder(row, buildRow);
  }

  Widget _closedGroup(BuildContext context) => Semantics(
    expanded: _showClosed,
    button: true,
    child: InkWell(
      onTap: () => setState(() => _showClosed = !_showClosed),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 13),
        child: Row(
          spacing: 8,
          children: [
            Icon(
              _showClosed ? Icons.expand_more : Icons.chevron_right,
              size: 16,
            ),
            Flexible(
              child: Text(
                context.l10n.threadStatusClosed,
                style: context.text.labelMedium,
              ),
            ),
            Text(
              '${widget.data.closed.length}',
              style: context.text.labelMedium,
            ),
          ],
        ),
      ),
    ),
  );
}
