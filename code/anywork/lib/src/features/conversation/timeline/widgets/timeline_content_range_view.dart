import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../shared/studio_driver_keys.dart';
import 'timeline_activity_row.dart';

const timelineBodyWindowMaxBytes = 64 * 1024;

class TimelineBodyReadQualification extends InheritedWidget {
  const TimelineBodyReadQualification({
    required this.value,
    required super.child,
    super.key,
  });

  final Object value;

  static Object? of(BuildContext context) => context
      .dependOnInheritedWidgetOfExactType<TimelineBodyReadQualification>()
      ?.value;

  @override
  bool updateShouldNotify(TimelineBodyReadQualification oldWidget) =>
      !identical(value, oldWidget.value);
}

/// The enclosing semantic disclosure is already the user's read intent.
/// Mounted bodies therefore do not require a second click. A declared summary
/// uses the same bounded read, but remains a single line in its member header.
class TimelineBodyReadIntent extends InheritedWidget {
  const TimelineBodyReadIntent({
    required super.child,
    this.enabled = true,
    this.summary = false,
    this.scrollable = false,
    this.bodyBuilder,
    this.onRead,
    super.key,
  });
  final bool enabled;
  final bool summary;
  final bool scrollable;
  final Widget Function(String text)? bodyBuilder;
  final ValueChanged<BodyWindow>? onRead;
  static ValueChanged<BodyWindow>? onReadOf(BuildContext context) => context
      .dependOnInheritedWidgetOfExactType<TimelineBodyReadIntent>()
      ?.onRead;
  static Widget Function(String text)? bodyBuilderOf(BuildContext context) =>
      context
          .dependOnInheritedWidgetOfExactType<TimelineBodyReadIntent>()
          ?.bodyBuilder;
  static bool of(BuildContext context) =>
      context
          .dependOnInheritedWidgetOfExactType<TimelineBodyReadIntent>()
          ?.enabled ??
      false;
  static bool summaryOf(BuildContext context) =>
      context
          .dependOnInheritedWidgetOfExactType<TimelineBodyReadIntent>()
          ?.summary ??
      false;
  static bool scrollableOf(BuildContext context) =>
      context
          .dependOnInheritedWidgetOfExactType<TimelineBodyReadIntent>()
          ?.scrollable ??
      false;
  @override
  bool updateShouldNotify(TimelineBodyReadIntent oldWidget) =>
      enabled != oldWidget.enabled ||
      summary != oldWidget.summary ||
      scrollable != oldWidget.scrollable ||
      onRead != oldWidget.onRead ||
      bodyBuilder != oldWidget.bodyBuilder;
}

/// Pure presentation for one already-admitted bounded content window.
///
/// The connector owns reads, eligibility, request generations, diagnostics and
/// Clipboard IO. This widget only renders immutable accepted values and invokes
/// synchronous actions.
class TimelineContentRangeView extends StatelessWidget {
  const TimelineContentRangeView({
    super.key,
    required this.itemId,
    required this.contentKey,
    required this.label,
    this.initiallyExpanded = false,
    this.disclosed = false,
    required this.loading,
    required this.active,
    required this.canRead,
    required this.onExpansionChanged,
    required this.onNext,
    required this.onCopy,
    required this.witness,
    this.window,
    this.error,
    this.bodyBuilder,
    this.frameBody,
    this.showInlineCopy = false,
  });

  final String itemId;
  final String contentKey;
  final String label;
  final bool initiallyExpanded;
  final bool disclosed;
  final bool loading;
  final bool active;
  final bool canRead;
  final bool showInlineCopy;
  final BodyWindow? window;
  final Object? error;
  final Widget Function(String text)? bodyBuilder;
  final Widget Function(Widget body)? frameBody;
  final ValueChanged<bool> onExpansionChanged;
  final VoidCallback? onNext;
  final VoidCallback? onCopy;
  final Widget Function(String text, Widget child) witness;

  @override
  Widget build(BuildContext context) {
    final window = this.window;
    final encoded = window?.bytesBase64;
    final bytes = encoded == null ? null : base64Decode(encoded);
    final text =
        window?.text ??
        (bytes == null ? '' : utf8.decode(bytes, allowMalformed: true));
    final length = bytes?.length ?? utf8.encode(text).length;
    final end = (window?.offset ?? 0) + length;
    final hasNext =
        window != null && length > 0 && !window.eof && end < window.totalBytes;
    final showRange = !disclosed || hasNext || (window?.offset ?? 0) > 0;
    final showCopy =
        window != null &&
        onCopy != null &&
        (showInlineCopy || bodyBuilder == null || showRange);
    final contents = <Widget>[
      if (loading) const LinearProgressIndicator(minHeight: 1),
      if (error != null)
        Text(
          error.toString(),
          style: context.text.bodySmall?.copyWith(color: context.colors.error),
        ),
      if (window != null) ...[
        if (showRange)
          Text(
            '字节 ${window.offset}–$end / ${window.totalBytes}',
            style: context.text.labelSmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
        const SizedBox(height: 4),
        // Decode only this admitted window; never accumulate the full body.
        witness(
          text,
          bodyBuilder == null
              ? Text(
                  text,
                  key: StudioDriverKeys.timelineContentWindow(
                    itemId,
                    contentKey,
                  ),
                  softWrap: true,
                )
              : KeyedSubtree(
                  key: StudioDriverKeys.timelineContentWindow(
                    itemId,
                    contentKey,
                  ),
                  child: bodyBuilder!(text),
                ),
        ),
      ],
    ];
    final actions = showCopy || hasNext
        ? Padding(
            padding: const EdgeInsets.only(top: 3),
            child: Wrap(
              alignment: frameBody == null
                  ? WrapAlignment.start
                  : WrapAlignment.end,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 4,
              children: [
                if (hasNext)
                  TextButton(
                    key: StudioDriverKeys.timelineContentNextWindow(
                      itemId,
                      contentKey,
                    ),
                    onPressed: active && !loading ? onNext : null,
                    child: const Text('下一段'),
                  ),
                if (showCopy)
                  IconButton(
                    key: StudioDriverKeys.timelineContentCopyWindow(
                      itemId,
                      contentKey,
                    ),
                    onPressed: active && !loading ? onCopy : null,
                    style: IconButton.styleFrom(
                      foregroundColor: context.colors.onSurfaceVariant,
                      minimumSize: const Size.square(28),
                      padding: EdgeInsets.zero,
                      visualDensity: VisualDensity.standard,
                      tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      shape: const CircleBorder(),
                    ),
                    icon: Icon(
                      Icons.copy_rounded,
                      size: 14,
                      semanticLabel: MaterialLocalizations.of(context)
                          .copyButtonLabel,
                    ),
                  ),
              ],
            ),
          )
        : null;
    final notReady = canRead
        ? null
        : Padding(
            padding: const EdgeInsetsDirectional.only(
              start: TimelineActivityRow.contentIndent,
              bottom: 4,
            ),
            child: Text(
              '内容读取尚未就绪',
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          );
    final frame = frameBody;
    final body = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (disclosed) ...[
          ...contents,
          if (frame == null) ?actions,
        ] else
          TimelineActivityDisclosure(
            key: StudioDriverKeys.timelineContentOpen(itemId, contentKey),
            initiallyExpanded: initiallyExpanded,
            enabled: !loading && active && canRead,
            onExpansionChanged: onExpansionChanged,
            titleBuilder: (context, expanded) => TimelineActivityRow(
              icon: Icons.article_outlined,
              label: label,
              active: loading,
              expanded: expanded,
            ),
            children: [...contents, ?actions],
          ),
        ?notReady,
      ],
    );
    return TimelineActivityTileTheme(
      child: frame == null
          ? body
          : Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [frame(body), if (disclosed) ?actions],
            ),
    );
  }
}
