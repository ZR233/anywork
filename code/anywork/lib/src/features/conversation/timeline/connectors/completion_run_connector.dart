import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../presentation/view_models/timeline_session_owner.dart';
import '../state/timeline_display_diagnostics.dart';
import '../state/timeline_display_unit.dart';
import '../state/timeline_image_resources.dart';
import '../widgets/timeline_content_range_view.dart';
import '../work_group/work_group_members_view.dart';
import 'timeline_media_connector.dart';

/// The expanded row lends its producer-defined range to the original feed.
class CompletionRunConnector extends StatefulWidget {
  const CompletionRunConnector({
    super.key,
    required this.unit,
    required this.content,
    required this.images,
    this.readAttachment,
    this.readLocation,
    this.bodyBuilder,
    this.monotonicMicros,
    this.onContentLayout,
  });

  final TimelineDisplayUnit unit;
  final TimelineDisplayLease content;
  final TimelineImageResources images;
  final Future<Uint8List> Function(String)? readAttachment;
  final Future<AttachmentLocationView?> Function(String)? readLocation;
  final Widget Function(String, String)? bodyBuilder;
  final int Function()? monotonicMicros;
  final void Function(String, int)? onContentLayout;

  @override
  State<CompletionRunConnector> createState() => _MembersState();
}

class _MembersState extends State<CompletionRunConnector>
    implements TimelineGroupDisplay {
  VoidCallback? _unregister;
  final _previousCursors = <String?>[];
  String? _cursor;
  Future<WorkGroupMemberPage>? _load;
  AsyncSnapshot<WorkGroupMemberPage> _snapshot = const AsyncSnapshot.nothing();

  @override
  TimelineWorkGroup? get group => widget.unit.body.feedGroup;

  @override
  void initState() {
    super.initState();
    _unregister = widget.content.registerGroupDisplay(this);
    _request();
  }

  @override
  void didUpdateWidget(CompletionRunConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.content, widget.content)) {
      _unregister?.call();
      _unregister = widget.content.registerGroupDisplay(this);
    }
    final previous = oldWidget.unit.body.feedGroup;
    if (previous != group || !identical(oldWidget.content, widget.content)) {
      _previousCursors.clear();
      _cursor = null;
      _request();
    }
  }

  void _request() {
    final group = this.group;
    _snapshot = const AsyncSnapshot.nothing();
    _load = group == null
        ? null
        : widget.content.loadWorkGroupMembers(group, cursor: _cursor);
  }

  @override
  void dispose() {
    _unregister?.call();
    super.dispose();
  }

  @override
  String get unitId => widget.unit.id;
  @override
  bool get isCurrent =>
      mounted && widget.content.canRead && widget.unit.expansion.bodyActive;
  @override
  bool get loading => _snapshot.connectionState == ConnectionState.waiting;
  @override
  Object? get error => _snapshot.error;
  @override
  Iterable<WorkGroupMember> get members =>
      isCurrent ? _snapshot.data?.members ?? const [] : const [];

  @override
  Widget build(BuildContext context) => FutureBuilder<WorkGroupMemberPage>(
    future: _load,
    builder: (context, snapshot) {
      _snapshot = snapshot;
      if (!isCurrent) return const SizedBox.shrink();
      if (snapshot.connectionState == ConnectionState.waiting) {
        return const LinearProgressIndicator(minHeight: 1);
      }
      if (snapshot.hasError) {
        return TextButton(
          onPressed: () => setState(_request),
          child: Text(snapshot.error.toString()),
        );
      }
      final page = snapshot.data;
      if (page == null) return const SizedBox.shrink();
      final next = page.next;
      final localizations = MaterialLocalizations.of(context);
      return TimelineBodyReadIntent(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (page.limitedMembers.isNotEmpty)
              Text(context.l10n.timelineWorkDetailsLimited),
            _members(page.members),
            if (_previousCursors.isNotEmpty || next != null)
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                children: [
                  IconButton(
                    tooltip: localizations.previousPageTooltip,
                    onPressed: _previousCursors.isEmpty
                        ? null
                        : () => setState(() {
                            _cursor = _previousCursors.removeLast();
                            _request();
                          }),
                    icon: const Icon(Icons.chevron_left),
                  ),
                  IconButton(
                    tooltip: localizations.nextPageTooltip,
                    onPressed: next == null
                        ? null
                        : () => setState(() {
                            _previousCursors.add(_cursor);
                            _cursor = next;
                            _request();
                          }),
                    icon: const Icon(Icons.chevron_right),
                  ),
                ],
              ),
          ],
        ),
      );
    },
  );

  Widget _members(List<WorkGroupMember> members) {
    final read = widget.readAttachment;
    return WorkGroupMembersView(
      members: members,
      isLive: false,
      bodyBuilder: widget.bodyBuilder,
      isDisplayActive: () => isCurrent,
      monotonicMicros: widget.monotonicMicros,
      onContentLayout: widget.onContentLayout,
      attachmentBuilder: read == null
          ? null
          : (item) => TimelineAttachmentsConnector(
              item: item,
              resources: widget.images,
              readAttachment: read,
              readLocation: widget.readLocation,
              isActive: () => isCurrent,
            ),
    );
  }
}
