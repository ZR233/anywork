import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../models/subagent_list_data.dart';
import '../widgets/subagent_cat.dart';
import '../widgets/subagent_row.dart';

/// A sliver in the same scroll view as the current agent's details.
class SubagentList extends StatefulWidget {
  const SubagentList({required this.data, required this.onOpen, super.key});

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
  String? _expanded;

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
    final id = _expanded;
    if (id != null &&
        !widget.data.members.any((row) => row.threadId == id) &&
        !(_showClosed && widget.data.closed.any((row) => row.threadId == id))) {
      _expanded = null;
    }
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
    final motion =
        TickerMode.valuesOf(context).enabled &&
        !MediaQuery.disableAnimationsOf(context) &&
        data.members.any((row) => row.action != CatAction.rest);
    return SliverMainAxisGroup(
      slivers: [
        SliverToBoxAdapter(child: _header(context, motion)),
        _rows(data.members, motion && !_paused ? _clock : null),
        if (data.closed.isNotEmpty) ...[
          SliverToBoxAdapter(child: _closedGroup(context)),
          if (_showClosed) _rows(data.closed, null),
        ],
        SliverToBoxAdapter(
          child: Divider(height: 1, color: context.colors.outlineVariant),
        ),
      ],
    );
  }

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
        final expanded = row.threadId == _expanded;
        return SubagentRow(
          key: ValueKey(row.threadId),
          data: row,
          expanded: expanded,
          first: index == 0,
          clock: clock,
          sheet: _sheet?.image,
          onTap: () =>
              setState(() => _expanded = expanded ? null : row.threadId),
          onOpen: () => widget.onOpen(row.threadId),
        );
      },
    );
  }

  Widget _closedGroup(BuildContext context) => Semantics(
    expanded: _showClosed,
    button: true,
    child: InkWell(
      onTap: () => setState(() {
        _showClosed = !_showClosed;
        if (!_showClosed &&
            widget.data.closed.any((row) => row.threadId == _expanded)) {
          _expanded = null;
        }
      }),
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
