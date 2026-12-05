import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter_chat_core/flutter_chat_core.dart';
import 'package:flutter_chat_ui/flutter_chat_ui.dart';
import 'package:anywork_client/models.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../domain/models/timeline_commands.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/draft_attachment_image.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../../composer/views/composer_submission_status.dart';
import '../../../../shared/latest_scroll.dart';
import '../state/chat_item_presentation.dart';
import '../state/timeline_display_unit.dart';
import '../state/timeline_feed_projection.dart';
import '../connectors/timeline_feed_body_connector.dart';
import '../state/timeline_ui_controllers.dart';
import '../state/timeline_view_state.dart';
import '../../../../shared/studio_markdown.dart';
import '../widgets/timeline_event_content.dart';
import '../widgets/chat_item_view.dart';

typedef CanonicalPresentationBuilder = Widget Function(
  ChatItemPresentation item,
  Widget Function(ChatItemPresentation) render,
);

/// Pure view: immutable presentation state, typed actions and borrowed UI-only
/// controllers. Media, detail and platform actions are injected by Connector.
class TimelineView extends StatefulWidget {
  const TimelineView({
    super.key,
    required this.threadId,
    required this.view,
    this.submissions = const [],
    this.submissionControlsBuilder,
    required this.controls,
    required this.onLoadOlder,
    required this.onRetryOlder,
    required this.onReturnLive,
    required this.onEnterHistory,
    required this.onRetryConnection,
    required this.onLink,
    required this.isSafeLink,
    required this.remoteImageBuilder,
    this.planSummary,
    this.attachmentBuilder,
    this.monotonicMicros,
    this.onContentLayout,
    this.onCurrentContentLayout,
    this.onCurrentContentUnmounted,
    this.isDisplayActive,
    this.groupMembersBuilder,
    this.canonicalPresentationBuilder,
  });
  final String threadId;
  final TimelineSessionViewState view;
  final List<ComposerSubmission> submissions;
  final Widget Function(ComposerSubmission)? submissionControlsBuilder;
  final TimelineUiControllers controls;
  final Future<void> Function() onLoadOlder;
  final Future<void> Function() onRetryOlder;
  final Future<bool> Function() onReturnLive;
  final VoidCallback onEnterHistory;
  final VoidCallback onRetryConnection;
  final ValueChanged<String> onLink;
  final bool Function(String) isSafeLink;
  final Widget Function(BuildContext, String) remoteImageBuilder;
  final Widget? planSummary;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;
  final int Function()? monotonicMicros;
  final void Function(String itemId, int layoutCompletedMicros)?
  onContentLayout;
  final void Function(String itemId, int layoutCompletedMicros)?
  onCurrentContentLayout;
  final void Function(String itemId)? onCurrentContentUnmounted;
  final bool Function()? isDisplayActive;
  final Widget Function(TimelineDisplayUnit unit)? groupMembersBuilder;
  final CanonicalPresentationBuilder? canonicalPresentationBuilder;

  @override
  State<TimelineView> createState() => _TimelineViewState();
}

class _TimelineViewState extends State<TimelineView> {
  final _latestScroll = GlobalKey<LatestScrollViewportState>();
  // Flyer may ask for visible children again after a sliver insertion.
  // Reuse the rendered content of unchanged messages without retaining old rows.
  Expando<Widget> _messageContent = Expando();
  StreamSubscription<ChatOperation>? _operations;
  bool _scheduled = false;
  // Only a layout barrier, not a request gate. Every entry still delegates
  // single-flight and errors to the existing session owner.
  int _pendingPageLayouts = 0;
  bool _recheckFillAfterPage = false;
  bool _tickersEnabled = true;
  @override
  void initState() {
    super.initState();
    widget.controls.bind();
    _operations = widget.controls.controller.operationsStream.listen(
      (_) => _scheduleFill(recheckAfterPage: true),
    );
    _scheduleFill();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _tickersEnabled = TickerMode.valuesOf(context).enabled;
    _scheduleFill();
  }

  @override
  void didUpdateWidget(covariant TimelineView oldWidget) {
    super.didUpdateWidget(oldWidget);
    assert(
      identical(widget.controls, oldWidget.controls),
      'A new generation requires a new Chat subtree key',
    );
    if (widget.onLink != oldWidget.onLink ||
        widget.isSafeLink != oldWidget.isSafeLink ||
        widget.remoteImageBuilder != oldWidget.remoteImageBuilder ||
        widget.attachmentBuilder != oldWidget.attachmentBuilder ||
        widget.monotonicMicros != oldWidget.monotonicMicros ||
        widget.onContentLayout != oldWidget.onContentLayout ||
        widget.onCurrentContentLayout != oldWidget.onCurrentContentLayout ||
        widget.onCurrentContentUnmounted !=
            oldWidget.onCurrentContentUnmounted ||
        widget.isDisplayActive != oldWidget.isDisplayActive ||
        widget.groupMembersBuilder != oldWidget.groupMembersBuilder ||
        widget.canonicalPresentationBuilder !=
            oldWidget.canonicalPresentationBuilder) {
      _messageContent = Expando();
    }
    final oldSubmissionIds = {
      for (final submission in oldWidget.submissions) submission.inputId,
    };
    if (widget.submissions.any(
      (submission) => !oldSubmissionIds.contains(submission.inputId),
    )) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (_displayActive) {
          unawaited(_latestScroll.currentState?.requestLatest(force: true));
        }
      });
    }
    _scheduleFill(recheckAfterPage: oldWidget.view != widget.view);
  }

  @override
  void dispose() {
    unawaited(_operations?.cancel());
    unawaited(widget.controls.unbind());
    super.dispose();
  }

  bool get _displayActive {
    if (!mounted ||
        !_tickersEnabled ||
        widget.controls.isRetired ||
        !(widget.isDisplayActive?.call() ?? true)) {
      return false;
    }
    var visible = true;
    context.visitAncestorElements((element) {
      final ancestor = element.widget;
      if ((ancestor is Offstage && ancestor.offstage) ||
          (ancestor is Opacity && ancestor.opacity == 0)) {
        visible = false;
        return false;
      }
      return true;
    });
    return visible;
  }

  bool get _canPage =>
      _displayActive &&
      widget.view.connection == TimelineConnectionPhase.ready &&
      widget.view.hasOlder &&
      !widget.view.isLoadingOlder &&
      widget.view.olderError == null;
  void _scheduleFill({bool recheckAfterPage = false}) {
    if (!mounted) return;
    if (_pendingPageLayouts != 0) {
      _recheckFillAfterPage |= recheckAfterPage;
      return;
    }
    if (_scheduled) return;
    _scheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _scheduled = false;
      if (!mounted || !_canPage || _pendingPageLayouts != 0) return;
      final scroll = widget.controls.scrollController;
      if (!scroll.hasClients) return;
      final position = scroll.position;
      if (position.hasContentDimensions &&
          position.viewportDimension > 0 &&
          position.maxScrollExtent <= position.minScrollExtent + .5) {
        unawaited(_loadOlder());
      }
    });
    WidgetsBinding.instance.ensureVisualUpdate();
  }

  Future<void> _loadOlder({bool retry = false}) async {
    if (!_displayActive || (!retry && !_canPage)) return;
    final controls = widget.controls;
    final scroll = controls.scrollController;
    if (!scroll.hasClients ||
        !scroll.position.hasContentDimensions ||
        scroll.position.viewportDimension <= 0) {
      return;
    }
    final before = widget.view.olderCursor;
    _pendingPageLayouts++;
    try {
      await (retry ? widget.onRetryOlder() : widget.onLoadOlder());
    } finally {
      // Page completion (including the SDK/ACK path) never waits for layout.
      unawaited(_afterPageLayout(controls, before));
    }
  }

  Future<void> _afterPageLayout(
    TimelineUiControllers controls,
    String? before,
  ) async {
    // Metadata may be published without a ChatOperation or a geometry change.
    // Inspect that publication only after its next actual build/layout frame.
    await WidgetsBinding.instance.endOfFrame;
    if (!mounted || !identical(widget.controls, controls)) return;
    _pendingPageLayouts--;
    if (_pendingPageLayouts != 0) return;
    // A new live cut can invalidate the pending fill and reuse its cursor.
    // Metrics and published state request a fresh check after this layout.
    final recheck = _recheckFillAfterPage || widget.view.olderCursor != before;
    _recheckFillAfterPage = false;
    if (recheck && _canPage) _scheduleFill();
  }

  void _pageOnUserScroll(ScrollUpdateNotification notification) {
    final metrics = notification.metrics;
    if ((notification.scrollDelta ?? 0) > 0 &&
        metrics.extentAfter <= metrics.viewportDimension) {
      unawaited(_loadOlder());
    }
  }

  Widget _body(String id, String text) => StudioMarkdown(
    id: id,
    text: text,
    onLink: widget.onLink,
    isSafeLink: widget.isSafeLink,
    imageBuilder: widget.remoteImageBuilder,
  );

  @override
  Widget build(BuildContext context) => _TimelineVisibleFrame(
    onFrame: _scheduleFill,
    child: _buildTimeline(context),
  );

  late final _builders = Builders(
    composerBuilder: (_) => const SizedBox.shrink(),
    scrollToBottomBuilder: (_, _, _) => const SizedBox.shrink(),
    emptyChatListBuilder: (context) => widget.submissions.isNotEmpty
        ? const SizedBox.shrink()
        : Center(
            child: SelectionContainer.disabled(
              child: Text(
                context.l10n.timelineEmptyMessage,
                style: context.text.bodyMedium,
              ),
            ),
          ),
    chatAnimatedListBuilder: (context, itemBuilder) => ChatAnimatedList(
      reversed: true,
      itemBuilder: itemBuilder,
      scrollController: widget.controls.scrollController,
      insertAnimationDuration: Duration.zero,
      removeAnimationDuration: Duration.zero,
      shouldScrollToEndWhenSendingMessage: false,
      handleSafeArea: false,
      topPadding: 16,
      bottomPadding: 16,
      keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.manual,
      bottomSliver: widget.planSummary == null && widget.submissions.isEmpty
          ? null
          : SliverToBoxAdapter(
              child: Column(
                children: [
                  if (widget.planSummary != null) widget.planSummary!,
                  for (final submission in widget.submissions)
                    _ComposerSubmissionCard(
                      submission: submission,
                      bodyBuilder: _body,
                      controls: widget.submissionControlsBuilder?.call(
                        submission,
                      ),
                    ),
                ],
              ),
            ),
    ),
    chatMessageBuilder:
        (
          context,
          message,
          index,
          animation,
          child, {
          bool? isRemoved,
          required bool isSentByMe,
          MessageGroupStatus? groupStatus,
        }) {
          if (isRemoved == true) {
            return const SizedBox.shrink();
          }
          if (timelineFeedItemOf(message)?.deferred == null &&
              chatItemPresentationOf(message)?.isKnownEmptyText == true) {
            return const SizedBox.shrink();
          }
          return ChatMessage(
            key: StudioDriverKeys.timelineRow(message.id),
            message: message,
            index: index,
            animation: animation,
            isRemoved: isRemoved,
            groupStatus: groupStatus,
            horizontalPadding: 24,
            // 条目已由 Studio 投影分组，不再按作者和
            // 时间套用聊天气泡的第二套间距规则。
            verticalPadding: 12,
            verticalGroupedPadding: 12,
            child: SizedBox(width: double.infinity, child: child),
          );
        },
    customMessageBuilder:
        (
          context,
          message,
          index, {
          required bool isSentByMe,
          MessageGroupStatus? groupStatus,
        }) => _messageContent[message] ??= _buildMessageContent(
          message,
          isSentByMe,
        ),
  );

  Widget _buildMessageContent(Message message, bool isSentByMe) {
    final item = chatItemPresentationOf(message)!;
    final promptBubble = isSentByMe || item.authorId == 'parentAgent';
    Widget render(ChatItemPresentation resolved) => ChatItemView(
      item: resolved,
      promptBubble: promptBubble,
      bodyBuilder: _body,
      attachmentBuilder: widget.attachmentBuilder,
      monotonicMicros: widget.monotonicMicros,
      onContentLayout: widget.onContentLayout,
      onCurrentContentLayout: widget.onCurrentContentLayout,
      onCurrentContentUnmounted: widget.onCurrentContentUnmounted,
      isDisplayActive: widget.isDisplayActive,
      groupMembersBuilder: widget.groupMembersBuilder,
    );
    final original =
        widget.canonicalPresentationBuilder?.call(item, render) ?? render(item);
    final model = timelineFeedItemOf(message);
    final deferred = model?.deferred;
    final Widget rendered;
    if (model != null && deferred != null) {
      rendered = TimelineVisibleRead<TimelineItem>(
        key: ValueKey(deferred),
        pending: Column(
          children: [
            if (model is TimelineUserMessage || model is TimelineAssistantText)
              original,
            const LinearProgressIndicator(minHeight: 1),
          ],
        ),
        read: (feed, current) async {
          final read = feed.readBoundaryDetail;
          if (read == null) {
            throw StateError('Boundary detail reader unavailable');
          }
          final resolved = await read(deferred.eventId);
          if (!current() ||
              resolved.id != model.id ||
              resolved.seq != model.seq ||
              (resolved.deferred != null &&
                  resolved.deferred!.eventId != deferred.eventId)) {
            throw StateError(
              'Boundary detail no longer matches the visible event',
            );
          }
          return resolved;
        },
        builder: (resolved) {
          final presentation = chatItemPresentationOf(
            timelineFeedMessage(resolved),
          )!;
          final rendered = render(presentation);
          final content = resolved.deferred;
          if (content == null) return rendered;
          final visibleBodies = {
            for (final body in presentation.bodies) ?body.feedReference,
          };
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              rendered,
              if (content.dataRef case final reference?
                  when resolved is! TimelineStandaloneTool)
                timelineContentWindow(
                  item.id,
                  reference,
                  context.l10n.timelineMemberData,
                ),
              if (content.catalog case final catalog?)
                Builder(
                  builder: (context) {
                    final feed = TimelineFeedContent.of(context);
                    return TimelineContentPager<TimelineContentPage>(
                      key: ValueKey(catalog),
                      label: context.l10n.timelineMemberContentDirectory,
                      read: (cursor) async {
                        final read = feed?.readEventContents;
                        if (read == null || !(feed?.isActive() ?? false)) {
                          throw StateError('Event contents reader unavailable');
                        }
                        return read(catalog, cursor: cursor);
                      },
                      next: (page) => page.next,
                      entries: (page) => [
                        for (final body in page.contents)
                          if (!visibleBodies.contains(body))
                            timelineContentWindow(
                              item.id,
                              body,
                              body.logicalKey ?? body.bodyKey,
                            ),
                      ],
                    );
                  },
                ),
            ],
          );
        },
      );
    } else {
      rendered = original;
    }
    if (!promptBubble) return rendered;
    return Align(
      alignment: AlignmentDirectional.centerEnd,
      child: ConstrainedBox(
        constraints: const BoxConstraints(
          maxWidth: StudioLayout.conversationPromptWidth,
        ),
        child: rendered,
      ),
    );
  }

  Widget _buildTimeline(BuildContext context) {
    final controls = widget.controls;
    return Column(
      children: [
        if (widget.view.connection != TimelineConnectionPhase.ready)
          SelectionContainer.disabled(
            child: Row(
              key: StudioDriverKeys.timelineConnectionNotice,
              children: [
                Expanded(
                  child: Text(
                    widget.view.connectionError?.toString() ??
                        context.l10n.workspaceLoading,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                if (widget.view.connection == TimelineConnectionPhase.failed)
                  TextButton(
                    key: StudioDriverKeys.timelineRetryConnection,
                    onPressed: widget.onRetryConnection,
                    child: Text(context.l10n.sidebarRetry),
                  ),
              ],
            ),
          ),
        if (widget.view.isLoadingOlder)
          const LinearProgressIndicator(
            key: StudioDriverKeys.timelineLoadingOlder,
            minHeight: 1,
          ),
        if (widget.view.olderError != null)
          TextButton.icon(
            key: StudioDriverKeys.timelineRetryOlder,
            onPressed: widget.view.connection == TimelineConnectionPhase.ready
                ? () => unawaited(_loadOlder(retry: true))
                : null,
            icon: const Icon(Icons.refresh),
            label: Text(
              widget.view.olderError.toString(),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
            ),
          ),
        Expanded(
          child: LatestScrollViewport(
            key: _latestScroll,
            controller: controls.scrollController,
            useScrollBehaviorScrollbar: true,
            latestAtStart: true,
            isActive: () => _displayActive,
            historyPaused: widget.view.mode == TimelineDisplayMode.history,
            hasNewOutput: widget.view.hasNewOutput,
            onPause: widget.onEnterHistory,
            onResume: widget.onReturnLive,
            onUserScroll: _pageOnUserScroll,
            onMetricsChanged: () => _scheduleFill(recheckAfterPage: true),
            child: SelectionArea(
              child: Align(
                alignment: Alignment.topCenter,
                child: ConstrainedBox(
                  constraints: const BoxConstraints(
                    maxWidth: StudioLayout.conversationWidth,
                  ),
                  child: KeyedSubtree(
                    key: StudioDriverKeys.timeline,
                    child: Chat(
                      key: controls.chatKey,
                      currentUserId: 'user',
                      resolveUser: (id) async => User(id: id),
                      chatController: controls.controller,
                      backgroundColor: Colors.transparent,
                      builders: _builders,
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

class _ComposerSubmissionCard extends StatelessWidget {
  const _ComposerSubmissionCard({
    required this.submission,
    required this.bodyBuilder,
    this.controls,
  });

  final ComposerSubmission submission;
  final Widget Function(String id, String text) bodyBuilder;
  final Widget? controls;

  @override
  Widget build(BuildContext context) {
    final images = <AttachmentImage>[];
    final files = <Widget>[];
    for (final attachment in submission.attachments) {
      final image = draftAttachmentImage(attachment);
      if (image != null) {
        images.add(
          AttachmentImage(filename: attachment.filename, image: image),
        );
      } else {
        files.add(
          AttachmentFilePill(
            filename: attachment.filename,
            byteSize: attachment.byteSize,
            icon: attachment.modality == AttachmentModalityView.image
                ? Icons.link
                : null,
          ),
        );
      }
    }
    return Align(
      alignment: AlignmentDirectional.centerEnd,
      child: Container(
        key: ValueKey('composer-submission:${submission.inputId}'),
        margin: const EdgeInsetsDirectional.fromSTEB(24, 8, 24, 8),
        padding: const EdgeInsets.all(12),
        constraints: const BoxConstraints(
          maxWidth: StudioLayout.conversationPromptWidth,
        ),
        decoration: BoxDecoration(
          color: Theme.of(context).colorScheme.surfaceContainerHighest,
          borderRadius: BorderRadius.circular(12),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            if (submission.text.isNotEmpty)
              Align(
                alignment: AlignmentDirectional.centerStart,
                child: bodyBuilder(
                  'composer-submission:${submission.inputId}:body',
                  submission.text,
                ),
              ),
            if (submission.attachments.isNotEmpty)
              SelectionContainer.disabled(
                child: Padding(
                  padding: const EdgeInsets.only(top: 6),
                  child: MessageAttachments(
                    images: images,
                    files: files,
                    closeKey: StudioDriverKeys.timelineImageClose,
                  ),
                ),
              ),
            const SizedBox(height: 4),
            ComposerSubmissionStatus(phase: submission.phase),
            if (submission.error case final error?) ...[
              const SizedBox(height: 4),
              Text(
                error.toString(),
                style: Theme.of(context).textTheme.bodySmall
                    ?.copyWith(color: Theme.of(context).colorScheme.error),
              ),
            ],
            ?controls,
          ],
        ),
      ),
    );
  }
}

class ComposerSubmissionList extends StatelessWidget {
  const ComposerSubmissionList({
    super.key,
    required this.submissions,
    required this.bodyBuilder,
    this.submissionControlsBuilder,
  });

  final List<ComposerSubmission> submissions;
  final Widget Function(String id, String text) bodyBuilder;
  final Widget Function(ComposerSubmission)? submissionControlsBuilder;

  @override
  Widget build(BuildContext context) => SelectionArea(
    child: Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (final submission in submissions)
          _ComposerSubmissionCard(
            submission: submission,
            bodyBuilder: bodyBuilder,
            controls: submissionControlsBuilder?.call(submission),
          ),
      ],
    ),
  );
}

/// Observes actual rendering, including a retained layer becoming visible again
/// without rebuilding this widget or changing its scroll metrics.
class _TimelineVisibleFrame extends SingleChildRenderObjectWidget {
  const _TimelineVisibleFrame({required this.onFrame, required super.child});

  final VoidCallback onFrame;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _RenderTimelineVisibleFrame(onFrame);

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderTimelineVisibleFrame renderObject,
  ) {
    renderObject.onFrame = onFrame;
  }
}

class _RenderTimelineVisibleFrame extends RenderProxyBox {
  _RenderTimelineVisibleFrame(this.onFrame);

  VoidCallback onFrame;
  VoidCallback? _removeCompositionCallback;

  @override
  void paint(PaintingContext context, Offset offset) {
    super.paint(context, offset);
    _removeCompositionCallback?.call();
    // Flutter also invokes this callback when an ancestor layer is retained.
    // Only queue the existing post-frame demand check; do not mutate the layer
    // tree, schedule repeated frames or introduce another pagination owner.
    _removeCompositionCallback = context.addCompositionCallback((layer) {
      if (attached && layer.attached) onFrame();
    });
  }

  @override
  void detach() {
    _removeCompositionCallback?.call();
    _removeCompositionCallback = null;
    super.detach();
  }
}
