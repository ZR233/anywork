import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../state/chat_item_presentation.dart';
import '../widgets/timeline_expanded_items.dart';
import 'work_group_member_view.dart';
import 'work_group_presentation.dart';

/// Historical and live groups share the same forwarding projection and rows.
///
/// Live groups reconcile via [AnimatedList] and per-item [ValueNotifier]s so
/// inserting or updating a single member never rebuilds untouched siblings or
/// collapses their disclosed details.
class WorkGroupMembersView extends StatelessWidget {
  const WorkGroupMembersView({
    required this.members,
    this.isLive = false,
    this.now,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.isDisplayActive,
    this.monotonicMicros,
    this.onContentLayout,
    super.key,
  });

  final List<WorkGroupMember> members;
  final bool isLive;
  final DateTime Function()? now;
  final Widget Function(String, String)? bodyBuilder;
  final Widget Function(ChatItemPresentation)? attachmentBuilder;
  final bool Function()? isDisplayActive;
  final int Function()? monotonicMicros;
  final void Function(String, int)? onContentLayout;

  @override
  Widget build(BuildContext context) {
    final rows = workGroupPresentation(members);
    if (isLive) {
      return TimelineExpandedItems(
        child: _LiveWorkGroupMembersList(
          rows: rows,
          now: now,
          bodyBuilder: bodyBuilder,
          attachmentBuilder: attachmentBuilder,
          isDisplayActive: isDisplayActive,
          monotonicMicros: monotonicMicros,
          onContentLayout: onContentLayout,
        ),
      );
    }
    return TimelineExpandedItems.list(
      children: [
        for (final row in rows)
          WorkGroupMemberView(
            key: ValueKey(row.member.id),
            member: row.member,
            forwardedCalls: row.forwardedCalls,
            isLive: false,
            now: now,
            bodyBuilder: bodyBuilder,
            attachmentBuilder: attachmentBuilder,
            isDisplayActive: isDisplayActive,
            monotonicMicros: monotonicMicros,
            onContentLayout: onContentLayout,
          ),
      ],
    );
  }
}

final class _LiveMemberSlot {
  _LiveMemberSlot(this.id, WorkGroupMemberPresentation initial)
    : presentation = ValueNotifier<WorkGroupMemberPresentation>(initial);

  final String id;
  final GlobalKey subtreeKey = GlobalKey();
  final ValueNotifier<WorkGroupMemberPresentation> presentation;
  Widget? cachedChild;

  void dispose() {
    presentation.dispose();
  }
}

class _LiveWorkGroupMembersList extends StatefulWidget {
  const _LiveWorkGroupMembersList({
    required this.rows,
    required this.now,
    required this.bodyBuilder,
    required this.attachmentBuilder,
    required this.isDisplayActive,
    required this.monotonicMicros,
    required this.onContentLayout,
  });

  final List<WorkGroupMemberPresentation> rows;
  final DateTime Function()? now;
  final Widget Function(String, String)? bodyBuilder;
  final Widget Function(ChatItemPresentation)? attachmentBuilder;
  final bool Function()? isDisplayActive;
  final int Function()? monotonicMicros;
  final void Function(String, int)? onContentLayout;

  @override
  State<_LiveWorkGroupMembersList> createState() =>
      _LiveWorkGroupMembersListState();
}

class _LiveWorkGroupMembersListState extends State<_LiveWorkGroupMembersList> {
  final GlobalKey<AnimatedListState> _listKey = GlobalKey<AnimatedListState>();
  final ScrollController _scrollController = ScrollController();
  final List<_LiveMemberSlot> _slots = <_LiveMemberSlot>[];

  static const Duration _motionDuration = Duration(milliseconds: 160);

  Duration get _effectiveDuration =>
      (MediaQuery.maybeDisableAnimationsOf(context) ?? false)
      ? Duration.zero
      : _motionDuration;

  @override
  void initState() {
    super.initState();
    for (final row in widget.rows) {
      _slots.add(_LiveMemberSlot(row.member.id, row));
    }
  }

  @override
  void didUpdateWidget(covariant _LiveWorkGroupMembersList oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.now != oldWidget.now ||
        widget.bodyBuilder != oldWidget.bodyBuilder ||
        widget.attachmentBuilder != oldWidget.attachmentBuilder ||
        widget.isDisplayActive != oldWidget.isDisplayActive ||
        widget.monotonicMicros != oldWidget.monotonicMicros ||
        widget.onContentLayout != oldWidget.onContentLayout) {
      for (final slot in _slots) {
        slot.cachedChild = null;
      }
    }
    _reconcileRows(widget.rows);
  }

  @override
  void dispose() {
    for (final slot in _slots) {
      slot.dispose();
    }
    _scrollController.dispose();
    super.dispose();
  }

  void _reconcileRows(List<WorkGroupMemberPresentation> nextRows) {
    final duration = _effectiveDuration;
    final nextById = <String, WorkGroupMemberPresentation>{
      for (final row in nextRows) row.member.id: row,
    };

    // 1. Remove disappeared members from tail to head to keep indices stable.
    for (var i = _slots.length - 1; i >= 0; i--) {
      final slot = _slots[i];
      if (!nextById.containsKey(slot.id)) {
        _removeSlotAt(i, duration);
      }
    }

    // 2. If relative order of surviving members changed, remove out-of-order
    //    items so they can be cleanly inserted at their target positions.
    final nextOrder = <String>[
      for (final row in nextRows)
        if (_slots.any((slot) => slot.id == row.member.id)) row.member.id,
    ];
    final currentOrder = <String>[for (final slot in _slots) slot.id];
    if (!_sameOrder(currentOrder, nextOrder)) {
      var nextCursor = 0;
      for (var i = 0; i < _slots.length;) {
        if (nextCursor < nextOrder.length &&
            _slots[i].id == nextOrder[nextCursor]) {
          i++;
          nextCursor++;
        } else {
          final targetId = _slots[i].id;
          nextOrder.remove(targetId);
          _removeSlotAt(i, duration);
        }
      }
    }

    // 3. Update surviving members in place via per-item ValueNotifier (zero
    //    rebuilds for unchanged siblings) and insert newly arrived members.
    for (var i = 0; i < nextRows.length; i++) {
      final nextRow = nextRows[i];
      final id = nextRow.member.id;
      if (i < _slots.length && _slots[i].id == id) {
        final slot = _slots[i];
        if (slot.presentation.value != nextRow) {
          slot.presentation.value = nextRow;
        }
      } else {
        final slot = _LiveMemberSlot(id, nextRow);
        _slots.insert(i, slot);
        _listKey.currentState?.insertItem(i, duration: duration);
      }
    }
  }

  void _removeSlotAt(int index, Duration duration) {
    final removed = _slots.removeAt(index);
    final snapshot = removed.presentation.value;
    removed.dispose();
    _listKey.currentState?.removeItem(
      index,
      (context, animation) => _buildAnimatedTransition(
        context,
        animation,
        _buildStaticRow(snapshot),
      ),
      duration: duration,
    );
  }

  static bool _sameOrder(List<String> left, List<String> right) {
    if (left.length != right.length) return false;
    for (var i = 0; i < left.length; i++) {
      if (left[i] != right[i]) return false;
    }
    return true;
  }

  Widget _buildAnimatedTransition(
    BuildContext context,
    Animation<double> animation,
    Widget child,
  ) {
    if (MediaQuery.maybeDisableAnimationsOf(context) ?? false) {
      return child;
    }
    final curved = CurvedAnimation(
      parent: animation,
      curve: Curves.easeOutCubic,
    );
    return SizeTransition(
      sizeFactor: curved,
      alignment: Alignment.topCenter,
      child: FadeTransition(opacity: curved, child: child),
    );
  }

  Widget _buildStaticRow(WorkGroupMemberPresentation row) => KeyedSubtree(
    key: ValueKey(('removing', row.member.id)),
    child: Padding(
      padding: const EdgeInsets.symmetric(vertical: 1),
      child: WorkGroupMemberView(
        member: row.member,
        forwardedCalls: row.forwardedCalls,
        isLive: true,
        now: widget.now,
        bodyBuilder: widget.bodyBuilder,
        attachmentBuilder: widget.attachmentBuilder,
        isDisplayActive: widget.isDisplayActive,
        monotonicMicros: widget.monotonicMicros,
        onContentLayout: widget.onContentLayout,
      ),
    ),
  );

  Widget _buildLiveSlotChild(_LiveMemberSlot slot) => KeyedSubtree(
    key: slot.subtreeKey,
    child: Padding(
      padding: const EdgeInsets.symmetric(vertical: 1),
      child: ValueListenableBuilder<WorkGroupMemberPresentation>(
        valueListenable: slot.presentation,
        builder: (context, row, _) => WorkGroupMemberView(
          key: ValueKey(slot.id),
          member: row.member,
          forwardedCalls: row.forwardedCalls,
          isLive: true,
          now: widget.now,
          bodyBuilder: widget.bodyBuilder,
          attachmentBuilder: widget.attachmentBuilder,
          isDisplayActive: widget.isDisplayActive,
          monotonicMicros: widget.monotonicMicros,
          onContentLayout: widget.onContentLayout,
        ),
      ),
    ),
  );

  @override
  Widget build(BuildContext context) => Scrollbar(
    controller: _scrollController,
    child: AnimatedList(
      key: _listKey,
      controller: _scrollController,
      shrinkWrap: true,
      primary: false,
      padding: EdgeInsets.zero,
      initialItemCount: _slots.length,
      itemBuilder: (context, index, animation) {
        final slot = _slots[index];
        final child = slot.cachedChild ??= _buildLiveSlotChild(slot);
        return _buildAnimatedTransition(context, animation, child);
      },
    ),
  );
}
