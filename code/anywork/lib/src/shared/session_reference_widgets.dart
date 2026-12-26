import 'package:anywork_client/models.dart';
import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';

import '../l10n/studio_l10n.dart';

/// A typed drag is a selection gesture, never a text/clipboard permission.
class SessionReferenceDragSource extends StatelessWidget {
  const SessionReferenceDragSource({
    required this.reference,
    required this.child,
    super.key,
  });

  final SessionReference reference;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final preview = _ReferenceDragPreview(reference: reference);
    return _MouseSessionDraggable(
      key: ValueKey('session-reference-drag-${reference.threadId}'),
      data: reference,
      feedback: preview,
      child: _TouchSessionDraggable(
        data: reference,
        feedback: preview,
        hapticFeedbackOnStart: !MediaQuery.disableAnimationsOf(context),
        child: child,
      ),
    );
  }
}

class _ReferenceDragPreview extends StatelessWidget {
  const _ReferenceDragPreview({required this.reference});
  final SessionReference reference;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return Transform.translate(
      offset: const Offset(12, -12),
      child: TweenAnimationBuilder<double>(
        key: const ValueKey('session-reference-lift'),
        tween: Tween(begin: 0, end: 1),
        duration: MediaQuery.disableAnimationsOf(context)
            ? Duration.zero
            : const Duration(milliseconds: 140),
        curve: Curves.easeOutCubic,
        builder: (context, lift, _) => Transform.translate(
          offset: Offset(0, -3 * lift),
          child: Transform.scale(
            alignment: Alignment.topLeft,
            scale: .97 + .03 * lift,
            child: Material(
              key: const ValueKey('session-reference-drag-preview'),
              elevation: 1 + 4 * lift,
              color: colors.surfaceContainerHigh,
              borderRadius: BorderRadius.circular(12),
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 240),
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 9,
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(
                        Icons.forum_outlined,
                        size: 16,
                        color: colors.primary,
                      ),
                      const SizedBox(width: 8),
                      Flexible(
                        child: Text(
                          reference.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

// Restrict the framework recognizers themselves, not a remembered last device.
// The very first touch after mouse use must still long-press and allow scrolling.
class _MouseSessionDraggable extends Draggable<SessionReference> {
  const _MouseSessionDraggable({
    required super.data,
    required super.feedback,
    required super.child,
    super.key,
  }) : super(
         maxSimultaneousDrags: 1,
         dragAnchorStrategy: pointerDragAnchorStrategy,
       );

  @override
  MultiDragGestureRecognizer createRecognizer(
    GestureMultiDragStartCallback onStart,
  ) => super.createRecognizer(onStart)
    ..supportedDevices = const {
      PointerDeviceKind.mouse,
      PointerDeviceKind.trackpad,
    };
}

class _TouchSessionDraggable extends LongPressDraggable<SessionReference> {
  const _TouchSessionDraggable({
    required super.data,
    required super.feedback,
    required super.child,
    required super.hapticFeedbackOnStart,
  }) : super(
         maxSimultaneousDrags: 1,
         dragAnchorStrategy: pointerDragAnchorStrategy,
       );

  @override
  DelayedMultiDragGestureRecognizer createRecognizer(
    GestureMultiDragStartCallback onStart,
  ) => super.createRecognizer(onStart)
    ..supportedDevices = const {
      PointerDeviceKind.touch,
      PointerDeviceKind.stylus,
      PointerDeviceKind.invertedStylus,
    };
}

/// A bounded rail leaves the editor usable even with sixteen long titles.
class SessionReferenceRail extends StatefulWidget {
  const SessionReferenceRail({
    required this.references,
    this.onRemove,
    this.onOpen,
    this.onReference,
    this.projectNames = const {},
    this.animateAdditions = false,
    super.key,
  });

  final List<SessionReference> references;
  final ValueChanged<SessionReference>? onRemove;
  final ValueChanged<SessionReference>? onOpen;
  final ValueChanged<SessionReference>? onReference;
  final Map<String, String> projectNames;
  final bool animateAdditions;

  @override
  State<SessionReferenceRail> createState() => _SessionReferenceRailState();
}

class _SessionReferenceRailState extends State<SessionReferenceRail> {
  Set<String> _entering = {};
  @override
  void didUpdateWidget(covariant SessionReferenceRail oldWidget) {
    super.didUpdateWidget(oldWidget);
    final previous = {
      for (final reference in oldWidget.references) reference.threadId,
    };
    _entering = {
      for (final reference in widget.references)
        if (widget.animateAdditions && !previous.contains(reference.threadId))
          reference.threadId,
    };
  }

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    String projectLabel(SessionReference reference) =>
        widget.projectNames[reference.workspaceId] ??
        context.l10n.sessionReferenceUnknownProject;

    final duplicateTitles = <String>{};
    final titles = <String>{};
    final sameDisplay = <(String, String), List<SessionReference>>{};
    for (final reference in widget.references) {
      if (!titles.add(reference.title)) duplicateTitles.add(reference.title);
      sameDisplay
          .putIfAbsent((reference.title, projectLabel(reference)), () => [])
          .add(reference);
    }
    final suffixes = <String, String>{};
    for (final group in sameDisplay.values) {
      if (group.length < 2) continue;
      // Usually six trailing characters suffice. Expand only a genuinely
      // ambiguous group until even colliding short IDs remain distinguishable.
      var length = 6;
      while (true) {
        final codes = {
          for (final reference in group)
            reference.threadId: reference.threadId.length <= length
                ? reference.threadId
                : reference.threadId.substring(
                    reference.threadId.length - length,
                  ),
        };
        if (codes.values.toSet().length == codes.length) {
          suffixes.addAll(codes);
          break;
        }
        length++;
      }
    }
    String fullLabel(SessionReference reference) {
      final suffix = suffixes[reference.threadId];
      return '${reference.title} · ${projectLabel(reference)}'
          '${suffix == null ? '' : ' · #$suffix'}';
    }

    // Size is laid out normally, including empty, history and reduced-motion
    // rails. Only newly inserted chips animate their paint; no render object
    // starts a zero-duration layout animation from inside performLayout.
    return SelectionContainer.disabled(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxHeight: 84),
        child: SingleChildScrollView(
          primary: false,
          child: Wrap(
            spacing: 6,
            runSpacing: 4,
            children: [
              for (final reference in widget.references)
                _ReferenceChipEntrance(
                  key: ValueKey(reference.threadId),
                  animate: _entering.contains(reference.threadId),
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 260),
                    // InputChip only creates its own tooltip when onPressed or
                    // onSelected exists. Draft tags are delete-only, so own the
                    // identifying tooltip here for both draft and history.
                    child: Tooltip(
                      message: fullLabel(reference),
                      child: InputChip(
                        key: ValueKey(
                          'session-reference-${reference.threadId}',
                        ),
                        visualDensity: VisualDensity.compact,
                        avatar: Icon(
                          Icons.forum_outlined,
                          size: 15,
                          color: colors.primary,
                        ),
                        label: Text(
                          duplicateTitles.contains(reference.title)
                              ? fullLabel(reference)
                              : reference.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        onPressed: widget.onOpen == null
                            ? null
                            : () => widget.onOpen!(reference),
                        onDeleted: widget.onRemove != null
                            ? () => widget.onRemove!(reference)
                            : widget.onReference != null
                            ? () => widget.onReference!(reference)
                            : null,
                        deleteIcon: Icon(
                          widget.onRemove != null ? Icons.close : Icons.add,
                          size: 16,
                        ),
                        deleteButtonTooltipMessage: widget.onRemove != null
                            ? context.l10n.sessionReferenceRemove
                            : context.l10n.sessionReferenceAgain,
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class _ReferenceChipEntrance extends StatefulWidget {
  const _ReferenceChipEntrance({
    required this.animate,
    required this.child,
    super.key,
  });
  final bool animate;
  final Widget child;
  @override
  State<_ReferenceChipEntrance> createState() => _ReferenceChipEntranceState();
}

class _ReferenceChipEntranceState extends State<_ReferenceChipEntrance> {
  // Capture once per mounted identity, never replay unchanged chips.
  late final bool _animate = widget.animate;
  @override
  Widget build(BuildContext context) => TweenAnimationBuilder<double>(
    tween: Tween(begin: _animate ? 0 : 1, end: 1),
    duration: MediaQuery.disableAnimationsOf(context) || !_animate
        ? Duration.zero
        : const Duration(milliseconds: 150),
    curve: Curves.easeOutCubic,
    child: widget.child,
    builder: (context, value, child) => Opacity(
      opacity: value,
      child: Transform.translate(
        offset: Offset(0, 4 * (1 - value)),
        child: child,
      ),
    ),
  );
}

final class SessionReferenceCandidate {
  const SessionReferenceCandidate({
    required this.reference,
    required this.projectName,
    required this.updatedAt,
  });
  final SessionReference reference;
  final String projectName;
  final DateTime updatedAt;
}

final class SessionReferenceOptions {
  const SessionReferenceOptions({
    this.candidates = const [],
    this.loading = false,
    this.error,
    this.onRetry,
    this.onNext,
    this.onPrevious,
    this.groupLabel,
  });
  final List<SessionReferenceCandidate> candidates;
  final bool loading;
  final Object? error;
  final VoidCallback? onRetry;
  final VoidCallback? onNext;
  final VoidCallback? onPrevious;
  final String? groupLabel;
}

/// Null query releases directory demand; the builder itself stays mounted.
typedef SessionReferenceCatalogBuilder = Widget Function(
  String? query,
  Widget Function(SessionReferenceOptions) builder,
);
