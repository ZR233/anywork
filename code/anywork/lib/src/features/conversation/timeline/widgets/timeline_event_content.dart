import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../connectors/timeline_feed_body_connector.dart';
import 'timeline_activity_row.dart';
import 'timeline_content_range_view.dart';
import 'timeline_expandable_item.dart';

Widget timelineContentWindow(String item, BodyRef reference, String label) {
  final identity = (
    reference.ownerEventId,
    reference.bodyId,
    reference.logicalKey ?? reference.bodyKey,
  );
  if (reference.inlineText case final text?) {
    return TimelineExpandableItem(
      key: ValueKey(identity),
      titleBuilder: (_, expanded) => TimelineActivityRow(
        icon: Icons.description_outlined,
        label: label,
        expandable: true,
        expanded: expanded,
      ),
      children: [SelectableText(text)],
    );
  }
  return TimelineBodyReadIntent(
    key: ValueKey(identity),
    enabled: false,
    child: TimelineFeedBodyConnector(
      itemId: item,
      reference: reference,
      label: label,
      witness: (_, child) => child,
    ),
  );
}

class TimelineContentPager<T> extends StatefulWidget {
  const TimelineContentPager({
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
  State<TimelineContentPager<T>> createState() =>
      _TimelineContentPagerState<T>();
}

class _TimelineContentPagerState<T> extends State<TimelineContentPager<T>> {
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
