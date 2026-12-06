import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../widgets/timeline_activity_row.dart';
import '../widgets/timeline_expandable_item.dart';

class WorkMemberStagePager<T> extends StatefulWidget {
  const WorkMemberStagePager({
    super.key,
    required this.label,
    required this.read,
    required this.next,
    required this.entries,
  });

  final String label;
  final Future<T> Function(String?) read;
  final String? Function(T) next;
  final List<Widget> Function(T) entries;

  @override
  State<WorkMemberStagePager<T>> createState() =>
      _WorkMemberStagePagerState<T>();
}

class _WorkMemberStagePagerState<T> extends State<WorkMemberStagePager<T>> {
  Future<T>? _load;
  String? _cursor;

  void _read(String? cursor) => setState(() {
    _cursor = cursor;
    _load = widget.read(cursor);
  });

  @override
  Widget build(BuildContext context) => TimelineExpandableItem(
    titleBuilder: (_, expanded) => TimelineActivityRow(
      icon: Icons.data_object,
      label: widget.label,
      expandable: true,
      expanded: expanded,
    ),
    onExpansionChanged: (expanded) {
      if (expanded) {
        _read(null);
      } else {
        setState(() => _load = null);
      }
    },
    children: [
      if (_load != null)
        FutureBuilder<T>(
          future: _load,
          builder: (context, snapshot) {
            if (snapshot.connectionState != ConnectionState.done) {
              return const LinearProgressIndicator(minHeight: 1);
            }
            if (snapshot.hasError) {
              return TextButton(
                onPressed: () => _read(_cursor),
                child: Text(
                  '${context.l10n.timelineItemBodyRetry} · ${snapshot.error}',
                ),
              );
            }
            final page = snapshot.data as T;
            final localizations = MaterialLocalizations.of(context);
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                ...widget.entries(page),
                if (_cursor != null)
                  TextButton(
                    onPressed: () => _read(null),
                    child: Text(localizations.firstPageTooltip),
                  ),
                if (widget.next(page) case final next?)
                  TextButton(
                    onPressed: () => _read(next),
                    child: Text(localizations.nextPageTooltip),
                  ),
              ],
            );
          },
        ),
    ],
  );
}
