import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart' show ScrollDirection;
import 'package:flutter/services.dart' show HardwareKeyboard;
import 'package:flutter_chat_core/flutter_chat_core.dart';
import 'package:flutter_chat_ui/flutter_chat_ui.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/latest_scroll.dart';
import '../../../../shared/studio_chrome.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../../../../shared/widgets/attachment_lightbox.dart';
import '../../timeline/widgets/timeline_activity_row.dart';
import '../../timeline/widgets/timeline_expandable_item.dart';
import '../../timeline/widgets/timeline_prompt_bubble.dart';
import '../../timeline/widgets/timeline_reasoning_view.dart';
import '../state/acp_timeline_row.dart';
import '../state/acp_view_state.dart';
import '../widgets/acp_content_block_view.dart';
import '../widgets/acp_tool_card.dart';

typedef AcpFileDisplayWidgetBuilder = Widget Function(
  AcpTimelineToolCallItem item,
  String displayId,
  Widget fallback,
);

/// Localizes ACP compaction statuses without leaking raw English enum names.
String localizedAcpCompactionStatus(
  AppLocalizations l10n,
  AcpCompactionStatusKind status,
  String? rawStatus,
) => switch (status) {
  AcpCompactionStatusKind.inProgress => l10n.acpCompactionStatusInProgress,
  AcpCompactionStatusKind.completed => l10n.acpCompactionStatusCompleted,
  AcpCompactionStatusKind.failed => l10n.acpCompactionStatusFailed,
  AcpCompactionStatusKind.cancelled => l10n.acpCompactionStatusCancelled,
  AcpCompactionStatusKind.other =>
    rawStatus?.trim().isNotEmpty == true
        ? rawStatus!.trim()
        : l10n.timelineWaitUnknownStatus,
};

/// Pure conversation reading stream for ACP sessions.
class AcpConversationContentView extends StatefulWidget {
  const AcpConversationContentView({
    super.key,
    required this.threadId,
    required this.header,
    required this.rows,
    required this.itemBuilder,
    this.onInsertSlashCommand,
    this.onReconnect,
    this.onLoadEarlier,
    this.onReadEarlier,
    this.replaying = false,
  });

  final String threadId;
  final AcpTimelineHeaderViewState header;
  final List<AcpTimelineRow> rows;
  final Widget Function(BuildContext context, AcpTimelineRow row) itemBuilder;
  final ValueChanged<String>? onInsertSlashCommand;
  final VoidCallback? onReconnect;
  final Future<void> Function()? onLoadEarlier;
  final VoidCallback? onReadEarlier;
  final bool replaying;

  @override
  State<AcpConversationContentView> createState() =>
      _AcpConversationContentViewState();
}

class _AcpConversationContentViewState
    extends State<AcpConversationContentView> {
  static const _userId = 'user';
  static const _agentId = 'agent';
  static const _olderPageThreshold = 0.15;

  late ScrollController _scrollController;
  final _latestScroll = GlobalKey<LatestScrollViewportState>();
  late InMemoryChatController _chatController;
  late Map<String, AcpTimelineRow> _rowsById;
  late Map<String, int> _rowIndexById;
  var _readingTowardTop = false;
  var _paused = false;
  var _hasNewOutput = false;
  var _pagingEarlier = false;

  @override
  void initState() {
    super.initState();
    _scrollController = ScrollController();
    _chatController = InMemoryChatController(messages: _updateRows());
  }

  @override
  void didUpdateWidget(covariant AcpConversationContentView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.threadId != widget.threadId) {
      _readingTowardTop = false;
      _paused = false;
      _hasNewOutput = false;
      _pagingEarlier = false;
      _scrollController.dispose();
      _scrollController = ScrollController();
      _chatController.dispose();
      _chatController = InMemoryChatController(messages: _updateRows());
    } else if (!identical(oldWidget.rows, widget.rows)) {
      final oldLastId = oldWidget.rows.lastOrNull?.id;
      final newLast = widget.rows.lastOrNull;
      final appendedUserMessage =
          !widget.replaying &&
          newLast != null &&
          newLast.id != oldLastId &&
          newLast is AcpTimelineMessageRow &&
          newLast.item is AcpTimelineUserMessage;
      _syncMessages(_updateRows());
      if (appendedUserMessage) {
        _hasNewOutput = false;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) {
            unawaited(_latestScroll.currentState?.requestLatest(force: true));
          }
        });
      } else if (_paused &&
          widget.rows.length >= oldWidget.rows.length &&
          newLast != null) {
        _hasNewOutput = true;
      }
    }
  }

  Future<void> _requestLoadEarlier() async {
    final loadEarlier = widget.onLoadEarlier;
    if (loadEarlier == null || _pagingEarlier) return;
    _pagingEarlier = true;
    try {
      await loadEarlier();
      await WidgetsBinding.instance.endOfFrame;
    } finally {
      if (mounted) _pagingEarlier = false;
    }
  }

  void _syncMessages(List<Message> messages) {
    final existing = _chatController.messages;
    if (listEquals(existing, messages)) return;
    final count = existing.length;
    final start = count == 0 ? 0 : messages.indexOf(existing.first);
    if (start < 0 ||
        start + count > messages.length ||
        !listEquals(existing, messages.sublist(start, start + count))) {
      unawaited(_chatController.setMessages(messages, animated: false));
      return;
    }
    if (start > 0) {
      // In the reversed list this inserts above the existing reading position.
      unawaited(
        _chatController.insertAllMessages(
          messages.sublist(0, start),
          index: 0,
          animated: false,
        ),
      );
    }
    if (start + count < messages.length) {
      unawaited(
        _chatController.insertAllMessages(
          messages.sublist(start + count),
          animated: false,
        ),
      );
    }
  }

  bool _onScroll(ScrollNotification notification) {
    if (notification.depth != 0) return false;
    if (notification is UserScrollNotification) {
      _readingTowardTop = notification.direction == ScrollDirection.reverse;
      if (_readingTowardTop) widget.onReadEarlier?.call();
    }
    if (!_readingTowardTop || widget.onLoadEarlier == null) return false;
    // Flyer 2.12 invokes its edge check on metrics changes. Deliver the same
    // demand when a drag or wheel crosses the edge with unchanged dimensions.
    final movingTowardTop = switch (notification) {
      ScrollUpdateNotification(:final scrollDelta) => (scrollDelta ?? 0) > 0,
      OverscrollNotification(:final overscroll) => overscroll > 0,
      _ => false,
    };
    final metrics = notification.metrics;
    final extent = metrics.maxScrollExtent - metrics.minScrollExtent;
    if (movingTowardTop &&
        metrics.extentAfter <= extent * _olderPageThreshold) {
      unawaited(_requestLoadEarlier());
    }
    return false;
  }

  void _onPointerSignal(PointerSignalEvent event) {
    if (widget.onLoadEarlier == null ||
        event is! PointerScrollEvent ||
        !_scrollController.hasClients) {
      return;
    }
    final position = _scrollController.position;
    if (!position.hasContentDimensions || position.extentAfter > 0) return;

    final modifiers = ScrollConfiguration.of(context).pointerAxisModifiers;
    final usesHorizontalDelta =
        event.kind == PointerDeviceKind.mouse &&
        HardwareKeyboard.instance.logicalKeysPressed.any(modifiers.contains);
    final delta = usesHorizontalDelta
        ? event.scrollDelta.dx
        : event.scrollDelta.dy;
    if (delta >= 0) return;

    // At the older edge Flutter clamps the wheel delta to zero and emits no
    // scroll notification. Let any nested scrollable consume the signal first.
    GestureBinding.instance.pointerSignalResolver.register(event, (event) {
      unawaited(_requestLoadEarlier());
      event.respond(allowPlatformDefault: false);
    });
  }

  List<Message> _updateRows() {
    _rowsById = {for (final row in widget.rows) row.id: row};
    _rowIndexById = {
      for (final (index, row) in widget.rows.indexed) row.id: index,
    };
    // Flyer only needs row identity and sender for layout and send scrolling.
    // Streaming content updates the existing row without replacing its widget.
    return [
      for (final row in widget.rows)
        Message.custom(
          id: row.id,
          authorId: switch (row) {
            AcpTimelineMessageRow(item: AcpTimelineUserMessage()) => _userId,
            _ => _agentId,
          },
        ),
    ];
  }

  @override
  void dispose() {
    _chatController.dispose();
    _scrollController.dispose();
    super.dispose();
  }

  List<Widget> _buildStickyRuntimeNotices(BuildContext context) {
    final l10n = context.l10n;
    final header = widget.header;
    final notices = <Widget>[];
    final reconnectAction = header.canRecover && widget.onReconnect != null
        ? FilledButton.tonal(
            key: const ValueKey('acp-reconnect-button'),
            onPressed: widget.onReconnect,
            style: FilledButton.styleFrom(
              visualDensity: VisualDensity.compact,
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              minimumSize: const Size(0, 32),
            ),
            child: Text(l10n.acpReconnectAction),
          )
        : null;
    var actionAttached = false;
    Widget? takeAction() {
      if (actionAttached || reconnectAction == null) return null;
      actionAttached = true;
      return reconnectAction;
    }

    if (header.errorMessage case final err?) {
      notices.add(
        StudioNotice(
          icon: Icons.error_outline_rounded,
          title: l10n.acpNoticeErrorTitle,
          message: err,
          tone: StudioNoticeTone.danger,
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          trailing: takeAction(),
        ),
      );
    }
    if (header.disconnected) {
      notices.add(
        StudioNotice(
          icon: Icons.link_off_rounded,
          message: l10n.acpNoticeDisconnected,
          tone: StudioNoticeTone.warning,
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          trailing: takeAction(),
        ),
      );
    } else if (header.gapKind case final gap?) {
      notices.add(
        StudioNotice(
          icon: Icons.warning_amber_rounded,
          message: switch (gap) {
            AcpGapKind.windowExceeded => l10n.acpNoticeGapWindowExceeded,
            AcpGapKind.disconnected => l10n.acpNoticeGapDisconnected,
            AcpGapKind.encoding => l10n.acpNoticeGapEncoding,
          },
          tone: StudioNoticeTone.warning,
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          trailing: takeAction(),
        ),
      );
    } else if (header.observationEnded &&
        header.errorMessage == null &&
        header.historyKind != AcpHistoryOriginKind.residentWithoutObservation) {
      notices.add(
        StudioNotice(
          icon: Icons.info_outline_rounded,
          message: l10n.acpNoticeObservationEnded,
          tone: StudioNoticeTone.neutral,
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          trailing: takeAction(),
        ),
      );
    }
    return notices;
  }

  Widget? _buildHistoryProvenanceStrip(
    BuildContext context, {
    required bool hasRuntimeNotices,
  }) {
    final l10n = context.l10n;
    final header = widget.header;
    final (IconData icon, String message, bool isWarning)? info = switch (header
        .historyKind) {
      AcpHistoryOriginKind.resumedWithoutHistory
          when !header.loading && header.errorMessage == null =>
        (
          Icons.history_toggle_off_rounded,
          l10n.acpNoticeResumedWithoutHistory,
          false,
        ),
      AcpHistoryOriginKind.residentWithoutObservation => (
        Icons.history_toggle_off_rounded,
        l10n.acpNoticeResidentWithoutObservation,
        false,
      ),
      AcpHistoryOriginKind.incomplete
          when !hasRuntimeNotices && !header.loading =>
        (Icons.warning_amber_rounded, l10n.acpNoticeIncompleteHistory, true),
      _ => null,
    };
    if (info == null) return null;
    final (icon, message, isWarning) = info;
    final accent = isWarning
        ? StudioTone.warning.foreground(context)
        : context.colors.onSurfaceVariant;
    final lineColor = context.colors.outlineVariant.withValues(alpha: 0.65);
    return _CenteredReadingConstraint(
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: Row(
          children: [
            Expanded(child: Divider(height: 1, color: lineColor)),
            const SizedBox(width: 10),
            Icon(icon, size: 14, color: accent),
            const SizedBox(width: 6),
            Flexible(
              flex: 4,
              child: Text(
                message,
                textAlign: TextAlign.center,
                style: context.text.labelSmall?.copyWith(color: accent),
              ),
            ),
            const SizedBox(width: 10),
            Expanded(child: Divider(height: 1, color: lineColor)),
          ],
        ),
      ),
    );
  }

  Widget? _buildLiveRunningAnchor(BuildContext context) {
    if (!widget.header.running || widget.rows.isEmpty) return null;
    final last = widget.rows.last;
    final tailAlreadyActive = switch (last) {
      AcpTimelineProcessRow(:final active) => active,
      AcpTimelineMessageRow(item: AcpTimelineThoughtItem(:final active)) =>
        active,
      AcpTimelineMessageRow(
        item: AcpTimelineSessionUpdateItem(
          update: AcpCompactionUpdatePresentation(:final status),
        ),
      ) =>
        status == AcpCompactionStatusKind.inProgress,
      _ => false,
    };
    if (tailAlreadyActive) return null;
    final l10n = context.l10n;
    final streamingText =
        last is AcpTimelineMessageRow &&
        last.item is AcpTimelineAssistantMessage;
    return _CenteredReadingConstraint(
      child: Padding(
        padding: const EdgeInsets.only(top: 2, bottom: 8),
        child: TimelineActivityRow(
          key: const ValueKey('acp-live-running-anchor'),
          icon: streamingText ? Icons.edit_outlined : Icons.more_horiz_rounded,
          indicatorStyle: streamingText
              ? TimelineActivityIndicatorStyle.writing
              : TimelineActivityIndicatorStyle.restingCat,
          active: true,
          label: streamingText
              ? l10n.acpLiveStreamingResponse
              : l10n.acpLiveWaitingResponse,
          expandable: false,
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final welcome = _EmptySessionState(
      header: widget.header,
      onInsertSlashCommand: widget.onInsertSlashCommand,
    );
    final runtimeNotices = _buildStickyRuntimeNotices(context);
    final provenanceStrip = _buildHistoryProvenanceStrip(
      context,
      hasRuntimeNotices: runtimeNotices.isNotEmpty,
    );
    final liveAnchor = _buildLiveRunningAnchor(context);
    final isEmpty = widget.rows.isEmpty;

    final topSliver = isEmpty
        ? SliverFillRemaining(
            hasScrollBody: false,
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Column(
                mainAxisAlignment: MainAxisAlignment.center,
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (provenanceStrip != null) ...[
                    provenanceStrip,
                    const SizedBox(height: 16),
                  ],
                  if (runtimeNotices.isEmpty) welcome,
                ],
              ),
            ),
          )
        : provenanceStrip == null
        ? null
        : SliverToBoxAdapter(
            child: Padding(
              padding: const EdgeInsets.only(bottom: 12),
              child: provenanceStrip,
            ),
          );

    final Widget? bottomSliver;
    if (!isEmpty &&
        !widget.header.hasConversationalContent &&
        runtimeNotices.isEmpty) {
      bottomSliver = SliverToBoxAdapter(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(24, 24, 24, 24),
          child: Center(child: welcome),
        ),
      );
    } else if (liveAnchor != null) {
      bottomSliver = SliverToBoxAdapter(child: liveAnchor);
    } else {
      bottomSliver = null;
    }

    final viewport = LatestScrollViewport(
      key: _latestScroll,
      controller: _scrollController,
      latestAtStart: true,
      useScrollBehaviorScrollbar: true,
      hasNewOutput: _hasNewOutput,
      onPause: () {
        if (!_paused && mounted) setState(() => _paused = true);
      },
      onResume: () async {
        if (mounted && (_paused || _hasNewOutput)) {
          setState(() {
            _paused = false;
            _hasNewOutput = false;
          });
        }
        return true;
      },
      child: SelectionArea(
        key: ValueKey(widget.threadId),
        child: Chat(
          chatController: _chatController,
          currentUserId: _userId,
          resolveUser: (id) async => User(id: id),
          theme: ChatTheme.fromThemeData(Theme.of(context)),
          backgroundColor: Colors.transparent,
          builders: Builders(
            composerBuilder: (_) => const SizedBox.shrink(),
            emptyChatListBuilder: (_) => const SizedBox.shrink(),
            scrollToBottomBuilder: (_, _, _) => const SizedBox.shrink(),
            chatAnimatedListBuilder: (_, _) => Listener(
              onPointerSignal: _onPointerSignal,
              child: NotificationListener<ScrollNotification>(
                onNotification: _onScroll,
                child: ChatAnimatedList(
                  reversed: true,
                  itemBuilder: _buildItem,
                  scrollController: _scrollController,
                  onEndReached: widget.onLoadEarlier == null
                      ? null
                      : _requestLoadEarlier,
                  paginationThreshold: _olderPageThreshold,
                  shouldScrollToEndWhenSendingMessage: !widget.replaying,
                  physics: const AlwaysScrollableScrollPhysics(),
                  handleSafeArea: false,
                  keyboardDismissBehavior:
                      ScrollViewKeyboardDismissBehavior.manual,
                  topPadding: isEmpty ? 0 : 16,
                  bottomPadding: 12,
                  topSliver: topSliver,
                  bottomSliver: bottomSliver,
                ),
              ),
            ),
          ),
        ),
      ),
    );

    final body = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (runtimeNotices.isNotEmpty)
          _CenteredReadingConstraint(
            child: Padding(
              padding: const EdgeInsets.only(top: 10, bottom: 6),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                mainAxisSize: MainAxisSize.min,
                spacing: 6,
                children: runtimeNotices,
              ),
            ),
          ),
        Expanded(child: viewport),
      ],
    );

    final hasWorkspaceScrollScope = LatestScrollScope.hasScope(context);
    return LiveStatusMotionHost(
      child: hasWorkspaceScrollScope
          ? body
          : LatestScrollScope(
              child: Stack(
                children: [
                  Positioned.fill(child: body),
                  const Positioned(
                    left: 0,
                    right: 0,
                    bottom: 8,
                    child: ReturnToLatestButton(),
                  ),
                ],
              ),
            ),
    );
  }

  Widget _buildItem(
    BuildContext context,
    Message message,
    int index,
    Animation<double> animation, {
    MessagesGroupingMode? messagesGroupingMode,
    int? messageGroupingTimeoutInSeconds,
    bool? isRemoved,
  }) {
    if (isRemoved == true) return const SizedBox.shrink();
    final row = _rowsById[message.id];
    if (row == null) return const SizedBox.shrink();
    final rowIndex = _rowIndexById[row.id] ?? 0;
    final startsNewTurn =
        rowIndex > 0 &&
        row is AcpTimelineMessageRow &&
        row.item is AcpTimelineUserMessage;
    Widget child = widget.itemBuilder(context, row);
    if (startsNewTurn) {
      child = Padding(padding: const EdgeInsets.only(top: 10), child: child);
    }
    return _CenteredReadingConstraint(key: ValueKey(message.id), child: child);
  }
}

class _CenteredReadingConstraint extends StatelessWidget {
  const _CenteredReadingConstraint({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 24),
      child: Align(
        alignment: Alignment.topCenter,
        child: ConstrainedBox(
          constraints: const BoxConstraints(
            maxWidth: StudioLayout.conversationWidth,
          ),
          child: SizedBox(width: double.infinity, child: child),
        ),
      ),
    );
  }
}

class _EmptySessionState extends StatelessWidget {
  const _EmptySessionState({required this.header, this.onInsertSlashCommand});

  final AcpTimelineHeaderViewState header;
  final ValueChanged<String>? onInsertSlashCommand;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    if (header.loading && !header.ready) {
      return ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 380),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const SizedBox.square(
              dimension: 28,
              child: CircularProgressIndicator(strokeWidth: 2.2),
            ),
            const SizedBox(height: 16),
            Text(
              l10n.acpSessionConnectingTitle,
              style: context.text.titleMedium?.copyWith(
                fontWeight: FontWeight.w600,
              ),
              textAlign: TextAlign.center,
            ),
          ],
        ),
      );
    }

    final commands = header.availableCommands.take(6).toList();
    final serviceName = header.serviceName?.trim();
    final title = serviceName != null && serviceName.isNotEmpty
        ? l10n.acpSessionReadyEmptyWithService(serviceName)
        : l10n.acpSessionReadyEmptyTitle;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        StudioEmptyState(icon: Icons.hub_outlined, title: title, maxWidth: 460),
        if (commands.isNotEmpty) ...[
          const SizedBox(height: 20),
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 560),
            child: Wrap(
              alignment: WrapAlignment.center,
              spacing: 8,
              runSpacing: 8,
              children: [
                for (final cmd in commands)
                  ConstrainedBox(
                    constraints: const BoxConstraints(
                      minWidth: 220,
                      maxWidth: 272,
                    ),
                    child: _SlashCommandQuickCard(
                      command: cmd,
                      onTap: onInsertSlashCommand == null
                          ? null
                          : () => onInsertSlashCommand!(cmd.name),
                    ),
                  ),
              ],
            ),
          ),
        ],
      ],
    );
  }
}

class _SlashCommandQuickCard extends StatelessWidget {
  const _SlashCommandQuickCard({required this.command, this.onTap});

  final AcpSlashCommandPresentation command;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    return Material(
      color: colors.surfaceContainerLow,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(StudioRadii.md),
        side: BorderSide(color: colors.outlineVariant.withValues(alpha: 0.65)),
      ),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        key: ValueKey('acp-empty-cmd:${command.name}'),
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Row(
                children: [
                  Icon(Icons.terminal_rounded, size: 14, color: colors.primary),
                  const SizedBox(width: 6),
                  Flexible(
                    child: Text(
                      '/${command.name}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: context.text.labelMedium?.copyWith(
                        fontFamily: studioCodeFontFamily,
                        fontWeight: FontWeight.w600,
                        color: colors.onSurface,
                      ),
                    ),
                  ),
                  if (command.inputHint case final hint?
                      when hint.isNotEmpty) ...[
                    const SizedBox(width: 6),
                    StudioPill(label: hint, tone: StudioTone.neutral),
                  ],
                ],
              ),
              if (command.description.isNotEmpty) ...[
                const SizedBox(height: 4),
                Text(
                  command.description,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: context.text.bodySmall?.copyWith(
                    color: colors.onSurfaceVariant,
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// Pure presentation widget for a single ACP timeline entry (user bubble,
/// assistant document prose, collapsible thought track, tool card, or session
/// update row).
class AcpTimelineEntryView extends StatelessWidget {
  const AcpTimelineEntryView({
    super.key,
    required this.item,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.userImageBuilder,
    this.submittedImageBuilder,
    this.onOpenMarkdownResource,
    this.fileDisplayBuilder,
    this.padding = const EdgeInsets.only(bottom: 12),
    this.workGroupMember = false,
    this.initiallyExpanded = false,
  });

  final AcpTimelineItemPresentation item;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final AcpUserImageBuilder? userImageBuilder;
  final AcpSubmittedImageBuilder? submittedImageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;
  final AcpFileDisplayWidgetBuilder? fileDisplayBuilder;
  final EdgeInsetsGeometry padding;
  final bool workGroupMember;
  final bool initiallyExpanded;

  @override
  Widget build(BuildContext context) {
    final child = switch (item) {
      final AcpTimelineUserMessage user => _UserMessageBubble(
        item: user,
        userImageBuilder: userImageBuilder,
        submittedImageBuilder: submittedImageBuilder,
        isSafeLink: isSafeLink,
        onOpenLink: onOpenLink,
        onOpenMarkdownResource: onOpenMarkdownResource,
      ),
      final AcpTimelineAssistantMessage assistant => _AssistantProseBlock(
        item: assistant,
        isSafeLink: isSafeLink,
        onOpenLink: onOpenLink,
        imageBuilder: imageBuilder,
        onOpenMarkdownResource: onOpenMarkdownResource,
      ),
      final AcpTimelineThoughtItem thought => _buildThoughtView(
        context,
        thought,
      ),
      final AcpTimelineToolCallItem tool => () {
        final fallback = AcpToolCard(
          item: tool,
          workGroupMember: workGroupMember,
          initiallyExpanded: initiallyExpanded,
          isSafeLink: isSafeLink,
          onOpenLink: onOpenLink,
          imageBuilder: imageBuilder,
          onOpenMarkdownResource: onOpenMarkdownResource,
        );
        final displayId = tool.fileDisplayId;
        final builder = fileDisplayBuilder;
        if (displayId != null && builder != null) {
          return builder(tool, displayId, fallback);
        }
        return fallback;
      }(),
      final AcpTimelineSessionUpdateItem update => _SessionUpdateBlock(
        item: update,
        isSafeLink: isSafeLink,
        onOpenLink: onOpenLink,
        imageBuilder: imageBuilder,
        onOpenMarkdownResource: onOpenMarkdownResource,
      ),
    };
    return Padding(padding: padding, child: child);
  }

  Widget _buildThoughtView(BuildContext context, AcpTimelineThoughtItem item) {
    final summary = item.summary.trim().isNotEmpty ? item.summary : null;
    final textStyle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
      height: 1.55,
    );
    final body = item.blocks.isEmpty
        ? null
        : Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              for (var i = 0; i < item.blocks.length; i++) ...[
                if (i > 0) const SizedBox(height: 8),
                AcpContentBlockView(
                  id: '${item.id}:$i',
                  block: item.blocks[i],
                  isSafeLink: isSafeLink ?? _defaultSafeLink,
                  onOpenLink: onOpenLink,
                  imageBuilder: imageBuilder,
                  onOpenMarkdownResource: onOpenMarkdownResource,
                  textStyle: textStyle,
                ),
              ],
            ],
          );
    return TimelineReasoningView(
      summary: summary,
      running: item.active,
      body: body,
    );
  }
}

String _plainCopyText(List<AcpContentBlockPresentation> blocks) {
  final buffer = StringBuffer();
  for (final block in blocks) {
    switch (block) {
      case AcpTextBlockPresentation(:final text):
        if (text.trim().isEmpty) continue;
        if (buffer.isNotEmpty) buffer.write('\n\n');
        buffer.write(text);
      case AcpResourceLinkBlockPresentation(:final uri):
      case AcpTextResourceBlockPresentation(:final uri):
      case AcpBlobResourceBlockPresentation(:final uri):
        if (uri.trim().isEmpty) continue;
        if (buffer.isNotEmpty) buffer.write('\n');
        buffer.write(uri);
      case AcpSubmittedAttachmentBlockPresentation(:final attachment):
        buffer.writeln(attachment.filename);
      case AcpImageBlockPresentation():
      case AcpAudioBlockPresentation():
        break;
    }
  }
  return buffer.toString();
}

class _UserMessageBubble extends StatefulWidget {
  const _UserMessageBubble({
    required this.item,
    this.isSafeLink,
    this.onOpenLink,
    this.userImageBuilder,
    this.submittedImageBuilder,
    this.onOpenMarkdownResource,
  });

  final AcpTimelineUserMessage item;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpUserImageBuilder? userImageBuilder;
  final AcpSubmittedImageBuilder? submittedImageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  State<_UserMessageBubble> createState() => _UserMessageBubbleState();
}

class _UserMessageBubbleState extends State<_UserMessageBubble> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final item = widget.item;
    final copyText = _plainCopyText(item.blocks);
    final images = <AttachmentImage>[];
    final files = <Widget>[];
    final body = <Widget>[];
    for (final (index, block) in item.blocks.indexed) {
      final id = '${item.id}:$index';
      final image = acpUserAttachmentImage(
        block,
        id: id,
        userImageBuilder: widget.userImageBuilder,
        submittedImageBuilder: widget.submittedImageBuilder,
      );
      if (image != null) {
        images.add(image);
      } else if (block case AcpSubmittedAttachmentBlockPresentation(
        :final attachment,
        :final pending,
      )) {
        files.add(
          AcpSubmittedAttachmentPill(attachment: attachment, pending: pending),
        );
      } else {
        if (body.isNotEmpty) body.add(const SizedBox(height: 8));
        body.add(
          AcpContentBlockView(
            id: id,
            block: block,
            isSafeLink: widget.isSafeLink ?? _defaultSafeLink,
            onOpenLink: widget.onOpenLink,
            onOpenMarkdownResource: widget.onOpenMarkdownResource,
          ),
        );
      }
    }
    if (images.isNotEmpty || files.isNotEmpty) {
      if (body.isNotEmpty) body.add(const SizedBox(height: 8));
      body.add(
        MessageAttachments(
          images: images,
          files: files,
          closeKey: StudioDriverKeys.timelineImageClose,
        ),
      );
    }
    return Align(
      alignment: AlignmentDirectional.centerEnd,
      child: ConstrainedBox(
        constraints: const BoxConstraints(
          maxWidth: StudioLayout.conversationPromptWidth,
        ),
        child: MouseRegion(
          onEnter: (_) => setState(() => _hovered = true),
          onExit: (_) => setState(() => _hovered = false),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.end,
            mainAxisSize: MainAxisSize.min,
            children: [
              TimelinePromptBubble(
                collapsible: true,
                toggleKey: ValueKey('acp-user-bubble-toggle:${item.id}'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: body,
                ),
              ),
              if (copyText.trim().isNotEmpty) ...[
                const SizedBox(height: 2),
                StudioCopyIconButton(
                  buttonKey: ValueKey('acp-copy-message:${item.id}'),
                  text: copyText,
                  tooltip: context.l10n.acpCopyMessage,
                  copiedTooltip: context.l10n.timelineOutcomeCopied,
                  iconSize: 14,
                  padding: const EdgeInsets.all(4),
                  constraints: const BoxConstraints(
                    minWidth: 26,
                    minHeight: 26,
                  ),
                  idleOpacity: 0.38,
                  revealed: _hovered,
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _AssistantProseBlock extends StatefulWidget {
  const _AssistantProseBlock({
    required this.item,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
  });

  final AcpTimelineAssistantMessage item;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  State<_AssistantProseBlock> createState() => _AssistantProseBlockState();
}

class _AssistantProseBlockState extends State<_AssistantProseBlock> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final item = widget.item;
    final copyText = _plainCopyText(item.blocks);
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          for (var i = 0; i < item.blocks.length; i++) ...[
            if (i > 0) const SizedBox(height: 10),
            AcpContentBlockView(
              id: '${item.id}:$i',
              block: item.blocks[i],
              isSafeLink: widget.isSafeLink ?? _defaultSafeLink,
              onOpenLink: widget.onOpenLink,
              imageBuilder: widget.imageBuilder,
              onOpenMarkdownResource: widget.onOpenMarkdownResource,
            ),
          ],
          if (copyText.trim().isNotEmpty) ...[
            const SizedBox(height: 4),
            Align(
              alignment: AlignmentDirectional.centerStart,
              child: StudioCopyIconButton(
                buttonKey: ValueKey('acp-copy-message:${item.id}'),
                text: copyText,
                tooltip: context.l10n.acpCopyMessage,
                copiedTooltip: context.l10n.timelineOutcomeCopied,
                iconSize: 14,
                padding: const EdgeInsets.all(4),
                constraints: const BoxConstraints(minWidth: 26, minHeight: 26),
                idleOpacity: 0.38,
                revealed: _hovered,
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _SessionUpdateBlock extends StatelessWidget {
  const _SessionUpdateBlock({
    required this.item,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
  });

  final AcpTimelineSessionUpdateItem item;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return switch (item.update) {
      AcpNoticeUpdatePresentation(
        :final severity,
        :final title,
        :final description,
      ) =>
        () {
          final (icon, tone) = switch (severity) {
            AcpNoticeSeverityKind.info => (
              Icons.info_outline_rounded,
              StudioNoticeTone.info,
            ),
            AcpNoticeSeverityKind.warning => (
              Icons.warning_amber_rounded,
              StudioNoticeTone.warning,
            ),
            AcpNoticeSeverityKind.error => (
              Icons.error_outline_rounded,
              StudioNoticeTone.danger,
            ),
          };
          return StudioNotice(
            icon: icon,
            title: description == null ? null : title,
            message: description ?? title,
            tone: tone,
          );
        }(),
      AcpCompactionUpdatePresentation(
        :final status,
        :final rawStatus,
        :final summaryBlocks,
        :final errorMessage,
      ) =>
        () {
          final inProgress = status == AcpCompactionStatusKind.inProgress;
          final isIssue =
              status == AcpCompactionStatusKind.failed || errorMessage != null;
          final hasDetails = errorMessage != null || summaryBlocks.isNotEmpty;
          final statusLabel = localizedAcpCompactionStatus(
            l10n,
            status,
            rawStatus,
          );
          return TimelineExpandableItem(
            enabled: hasDetails,
            titleBuilder: (_, expanded) => TimelineActivityRow(
              icon: Icons.compress_rounded,
              indicatorStyle: TimelineActivityIndicatorStyle.compactingZip,
              active: inProgress && !isIssue,
              label: l10n.acpUpdateCompaction(statusLabel),
              isIssue: isIssue,
              expandable: hasDetails,
              expanded: expanded,
            ),
            detailChildren: hasDetails
                ? [
                    if (errorMessage != null)
                      Text(
                        errorMessage,
                        style: context.text.bodySmall?.copyWith(
                          color: context.colors.error,
                        ),
                      ),
                    for (var i = 0; i < summaryBlocks.length; i++)
                      AcpContentBlockView(
                        id: '${item.id}:summary:$i',
                        block: summaryBlocks[i],
                        isSafeLink: isSafeLink ?? _defaultSafeLink,
                        onOpenLink: onOpenLink,
                        imageBuilder: imageBuilder,
                        onOpenMarkdownResource: onOpenMarkdownResource,
                      ),
                  ]
                : null,
          );
        }(),
      AcpCompactionSummaryUpdatePresentation(:final blocks) =>
        TimelineExpandableItem(
          enabled: blocks.isNotEmpty,
          titleBuilder: (_, expanded) => TimelineActivityRow(
            icon: Icons.compress_rounded,
            label: l10n.acpCompactionSummaryTitle,
            expandable: blocks.isNotEmpty,
            expanded: expanded,
          ),
          detailChildren: blocks.isEmpty
              ? null
              : [
                  for (var i = 0; i < blocks.length; i++)
                    AcpContentBlockView(
                      id: '${item.id}:summary:$i',
                      block: blocks[i],
                      isSafeLink: isSafeLink ?? _defaultSafeLink,
                      onOpenLink: onOpenLink,
                      imageBuilder: imageBuilder,
                      onOpenMarkdownResource: onOpenMarkdownResource,
                    ),
                ],
        ),
    };
  }
}

bool _defaultSafeLink(String value) {
  final uri = Uri.tryParse(value.trim());
  if (uri == null || uri.host.isEmpty) return false;
  final scheme = uri.scheme.toLowerCase();
  return scheme == 'http' || scheme == 'https';
}
