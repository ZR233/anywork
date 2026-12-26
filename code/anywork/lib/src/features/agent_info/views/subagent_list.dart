import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../shared/studio_driver_keys.dart';
import '../models/subagent_list_data.dart';
import '../widgets/subagent_cat.dart';
import '../widgets/subagent_row.dart';

typedef ChildDetailsBuilder = Widget Function(
  SubagentRowData row,
  Widget overview,
);

/// The sidebar shows either a directory or one agent. Unmounting the details
/// releases their observations. The directory keeps its own scroll position.
class SubagentList extends StatefulWidget {
  const SubagentList({
    required this.data,
    required this.currentDetails,
    required this.childDetails,
    required this.onOpen,
    super.key,
  });

  final Widget currentDetails;
  final ChildDetailsBuilder childDetails;

  final SubagentListData data;
  final ValueChanged<String> onOpen;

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
  bool _paused = false;
  bool _showClosed = false;
  final _scrollPosition = PageStorageBucket();
  bool _showCurrent = false;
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
  }

  void _loaded(ImageInfo image, bool synchronous) {
    _sheet?.dispose();
    setState(() => _sheet = image);
  }

  @override
  void didUpdateWidget(SubagentList oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_selectedId != null && _selected == null) _selectedId = null;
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
    final clock = allowMotion && !_paused ? _clock : null;
    if (_showCurrent || selected != null) {
      return _details(context, selected, clock);
    }
    return Material(
      key: StudioDriverKeys.agentInfoPanel,
      color: context.colors.surface,
      child: PageStorage(
        bucket: _scrollPosition,
        child: CustomScrollView(
          key: const PageStorageKey('members'),
          scrollCacheExtent: const ScrollCacheExtent.pixels(0),
          slivers: [
            SliverToBoxAdapter(child: _current(context)),
            SliverToBoxAdapter(
              child: _header(
                context,
                allowMotion &&
                    data.members.any((row) => row.action != CatAction.rest),
              ),
            ),
            _rows(data.members, clock),
            if (data.closed.isNotEmpty) ...[
              SliverToBoxAdapter(child: _closedGroup(context)),
              if (_showClosed) _rows(data.closed, null),
            ],
          ],
        ),
      ),
    );
  }

  Widget _current(BuildContext context) => Column(
    children: [
      ListTile(
        contentPadding: const EdgeInsetsDirectional.only(start: 16, end: 12),
        leading: const Icon(Icons.person_outline, size: 20),
        title: Text(
          context.l10n.agentInfoCurrent,
          style: context.text.titleSmall,
        ),
        trailing: const Icon(Icons.chevron_right, size: 18),
        onTap: () => setState(() => _showCurrent = true),
      ),
      Divider(height: 1, color: context.colors.outlineVariant),
    ],
  );

  Widget _details(
    BuildContext context,
    SubagentRowData? selected,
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
                onPressed: () => setState(() {
                  _showCurrent = false;
                  _selectedId = null;
                }),
                icon: const Icon(Icons.arrow_back, size: 16),
                label: Text(context.l10n.agentInfoBackToList),
              ),
              if (selected != null)
                TextButton.icon(
                  onPressed: () => widget.onOpen(selected.threadId),
                  label: Text(context.l10n.agentInfoOpenChild),
                  icon: const Icon(Icons.arrow_forward, size: 16),
                  iconAlignment: IconAlignment.end,
                ),
            ],
          ),
        ),
        Divider(height: 1, color: context.colors.outlineVariant),
        Expanded(
          child: selected == null
              ? widget.currentDetails
              : widget.childDetails(
                  selected,
                  SubagentOverview(
                    data: selected,
                    clock: clock,
                    sheet: _sheet?.image,
                  ),
                ),
        ),
      ],
    ),
  );

  Widget _header(BuildContext context, bool motion) {
    final count = widget.data.members.length;
    return Padding(
      padding: const EdgeInsetsDirectional.fromSTEB(16, 6, 8, 0),
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 42),
        child: Row(
          children: [
            Expanded(
              child: Row(
                children: [
                  Flexible(
                    child: Text(
                      context.l10n.agentInfoSubagents,
                      style: context.text.titleSmall?.copyWith(
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                  if (count > 0) ...[
                    const SizedBox(width: 8),
                    DecoratedBox(
                      decoration: BoxDecoration(
                        color: context.colors.surfaceContainerHigh,
                        borderRadius: BorderRadius.circular(StudioRadii.xs),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 7,
                          vertical: 2,
                        ),
                        child: Text('$count', style: context.text.labelSmall),
                      ),
                    ),
                  ],
                ],
              ),
            ),
            if (motion)
              IconButton(
                tooltip: _paused
                    ? context.l10n.agentInfoResumeCats
                    : context.l10n.agentInfoPauseCats,
                onPressed: () => setState(() => _paused = !_paused),
                icon: Icon(
                  _paused ? Icons.play_arrow_outlined : Icons.pause,
                  size: 18,
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _rows(List<SubagentRowData> rows, CatClock? clock) {
    final indices = {
      for (final (index, row) in rows.indexed) ValueKey(row.threadId): index,
    };
    return SliverList.builder(
      itemCount: rows.length,
      findChildIndexCallback: (key) => indices[key],
      itemBuilder: (_, index) {
        final row = rows[index];
        return SubagentRow(
          key: ValueKey(row.threadId),
          data: row,
          first: index == 0,
          clock: clock,
          sheet: _sheet?.image,
          onTap: () => setState(() => _selectedId = row.threadId),
        );
      },
    );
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
