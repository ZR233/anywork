import 'dart:async';
import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:anywork_client/conversation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../../app/app_graph.dart';
import '../../../../domain/models/timeline_commands.dart';
import '../../../../domain/timeline_file_download.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../composer/composer.dart';
import '../../../../platform/external_url_launcher.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/view_models/timeline_session_owner.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../view_models/timeline_view_model.dart';
import '../views/timeline_view.dart';
import '../state/chat_item_presentation.dart';
import '../state/timeline_display_unit.dart';
import '../widgets/timeline_markdown.dart';
import '../widgets/plan_summary_card.dart';
import 'timeline_media_connector.dart';
import 'timeline_file_download.dart';
import 'timeline_read_demand_viewport.dart';
import 'completion_run_connector.dart';
import 'timeline_feed_body_connector.dart';

/// The canonical feature entry. It only borrows the selected display: navigation
/// owns visible demand; providers and widget disposal do not close sessions.
class TimelineConnector extends ConsumerWidget {
  const TimelineConnector({
    super.key,
    required this.threadId,
    this.planConfirmation,
    this.planExpanded = true,
    this.onPlanToggle,
  });
  final String threadId;
  final PlanConfirmationView? planConfirmation;
  final bool planExpanded;
  final VoidCallback? onPlanToggle;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final owner = ref.watch(timelineSessionOwnerProvider);
    return TimelineReadDemandViewport(
      ownerIdentity: owner,
      onDemand: owner.updateReadDemand,
      child: _TimelineConnectorBody(
        threadId: threadId,
        planConfirmation: planConfirmation,
        planExpanded: planExpanded,
        onPlanToggle: onPlanToggle,
      ),
    );
  }
}

class _TimelineConnectorBody extends ConsumerStatefulWidget {
  const _TimelineConnectorBody({
    required this.threadId,
    this.planConfirmation,
    this.planExpanded = true,
    this.onPlanToggle,
  });
  final String threadId;
  final PlanConfirmationView? planConfirmation;
  final bool planExpanded;
  final VoidCallback? onPlanToggle;

  @override
  ConsumerState<_TimelineConnectorBody> createState() =>
      _TimelineConnectorBodyState();
}

class _TimelineConnectorBodyState
    extends ConsumerState<_TimelineConnectorBody> {
  Observation? _submissionsObservation;
  List<ComposerSubmission> _submissions = const [];
  String? _observedThreadId;
  (TimelineFileDownloadStart Function(String), TimelineDisplayLease)?
  _downloadOwner;
  TimelineFileDownloadStart? _startFileDownload;
  _TimelineRows? _rows;

  void _observeSubmissions(String threadId) {
    _submissionsObservation?.cancel();
    _observedThreadId = threadId;
    final composer = ref
        .read(anyworkClientProvider)
        .drafts
        .existingComposer(threadId);
    if (composer == null) {
      _submissions = const [];
      return;
    }
    final watch = composer.submissions.watchLatest((value) {
      if (!mounted || _observedThreadId != threadId) return;
      setState(() => _submissions = value);
    });
    _submissions = watch.value;
    _submissionsObservation = watch.observation;
  }

  @override
  void initState() {
    super.initState();
    _observeSubmissions(widget.threadId);
  }

  @override
  void didUpdateWidget(covariant _TimelineConnectorBody oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.threadId != widget.threadId) {
      _observeSubmissions(widget.threadId);
    }
  }

  @override
  void dispose() {
    _submissionsObservation?.cancel();
    super.dispose();
  }

  void _openLink(String raw) {
    final url = safeExternalWebUrl(raw);
    if (url == null || !mounted) return;
    unawaited(
      ref.read(externalUrlLauncherProvider)(url).catchError((Object error) {
        if (mounted) {
          ScaffoldMessenger.of(context)
              .showSnackBar(SnackBar(content: Text(error.toString())));
        }
      }),
    );
  }

  @override
  Widget build(BuildContext context) {
    final threadId = widget.threadId;
    final state = ref.watch(timelineViewModelProvider(threadId));
    final owner = ref.read(timelineSessionOwnerProvider);
    final observedView = state.asData?.value;
    final view = observedView?.threadId == threadId ? observedView : null;
    final lease = owner.lease(threadId);
    final fileDownloads = ref.watch(
      appGraphProvider.select((graph) => graph.fileDownloads),
    );
    final downloadOwner = fileDownloads == null || lease == null
        ? null
        : (fileDownloads, lease);
    if (downloadOwner != _downloadOwner) {
      _downloadOwner = downloadOwner;
      _startFileDownload = downloadOwner?.$1(threadId);
    }
    void retry() => ref.read(timelineSessionOwnerProvider).refresh(threadId);
    if (view == null || lease == null) {
      _rows = null;
      final failedView =
          lease == null &&
              view?.connection == TimelineConnectionPhase.failed &&
              identical(owner.source.value, view)
          ? view
          : null;
      final failedSession = failedView == null
          ? null
          : ref
                .read(anyworkClientProvider)
                .conversations
                .existingSession(threadId);
      // Provider assembly errors are not content failures. Display them without
      // turning content.refresh into a provider reconstruction action.
      final providerError = view == null ? state.asError?.error : null;
      final error = providerError ?? view?.connectionError;
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (providerError == null &&
                  view?.connection != TimelineConnectionPhase.failed)
                const SizedBox.square(
                  dimension: 20,
                  child: CircularProgressIndicator(strokeWidth: 2),
                ),
              Flexible(
                child: SingleChildScrollView(
                  child: Text(
                    error?.toString() ?? context.l10n.workspaceLoading,
                  ),
                ),
              ),
              Flexible(
                child: SingleChildScrollView(
                  child: ComposerSubmissionList(
                    submissions: _submissions,
                    submissionControlsBuilder: (submission) =>
                        ComposerSubmissionControls(
                          target: ComposerTarget.thread(
                            threadId: widget.threadId,
                          ),
                          submission: submission,
                        ),
                    bodyBuilder: (id, text) =>
                        _timelineMarkdown(id, text, (raw) {
                          if (_observedThreadId == threadId &&
                              !(lease?.isRetired ?? false) &&
                              identical(owner.lease(threadId), lease)) {
                            _openLink(raw);
                          }
                        }),
                  ),
                ),
              ),
              if (failedView != null && failedSession != null)
                TextButton(
                  key: StudioDriverKeys.timelineRetryConnection,
                  onPressed: () {
                    if (!context.mounted ||
                        !identical(owner.source.value, failedView) ||
                        failedView.threadId != threadId ||
                        owner.lease(threadId) != null ||
                        failedView.connection !=
                            TimelineConnectionPhase.failed) {
                      return;
                    }
                    ref.read(timelineSessionOwnerProvider).refresh(threadId);
                  },
                  child: Text(context.l10n.sidebarRetry),
                ),
            ],
          ),
        ),
      );
    }
    if (_rows?.lease != lease || _rows?.generation != view.generation) {
      _rows = _TimelineRows(
        owner: owner,
        lease: lease,
        generation: view.generation,
        readBytes: ref.read(anyworkClientProvider).readAttachmentBytes,
        onLink: _openLink,
      );
    }
    final rows = _rows!;
    bool active() =>
        identical(owner.lease(threadId), lease) && !lease.isRetired;

    final plan = widget.planConfirmation;
    final timeline = TimelineFeedContent(
      identity: lease,
      generation: view.generation,
      isActive: rows.isActive,
      readBodyWindow: lease.readBodyWindow,
      child: TimelineView(
        key: ObjectKey(lease),
        threadId: threadId,
        view: view,
        submissions: _submissions,
        submissionControlsBuilder: (submission) => ComposerSubmissionControls(
          target: ComposerTarget.thread(threadId: widget.threadId),
          submission: submission,
        ),
        controls: lease,
        groupMembersBuilder: rows.group,
        monotonicMicros: rows.monotonicMicros,
        isDisplayActive: rows.isActive,
        onContentLayout: rows.recordLayout,
        onLoadOlder: () => active()
            ? owner.loadOlder(threadId, generation: lease.generation)
            : Future.value(),
        onRetryOlder: () => active()
            ? owner.retryOlder(threadId, generation: lease.generation)
            : Future.value(),
        onReturnLive: () async {
          if (!mounted || !active()) return false;
          try {
            if (!await owner.returnToLive(threadId) || !mounted || !active()) {
              return false;
            }
          } catch (_) {
            // The owner publishes the connection failure and recovers its reader.
            return false;
          }
          final committed = owner.source.value;
          return committed?.threadId == threadId &&
              committed?.generation == lease.generation &&
              committed?.connection == TimelineConnectionPhase.ready &&
              committed?.mode == TimelineDisplayMode.live &&
              lease.mode == TimelineDisplayMode.live;
        },
        onEnterHistory: () {
          if (active()) {
            unawaited(
              owner
                  .enterHistory(threadId)
                  .catchError((Object _, StackTrace _) {}),
            );
          }
        },
        onRetryConnection: () {
          if (active()) retry();
        },
        attachmentBuilder: rows.attachments,
        onLink: rows.openLink,
        isSafeLink: _isSafeLink,
        remoteImageBuilder: _remoteImage,
        planSummary: plan == null
            ? null
            : Padding(
                padding: const EdgeInsets.symmetric(horizontal: 24),
                child: SelectionContainer.disabled(
                  child: PlanSummaryCard(
                    key: StudioDriverKeys.planSummary,
                    title: plan.title,
                    expanded: widget.planExpanded,
                    onToggle: widget.onPlanToggle,
                  ),
                ),
              ),
      ),
    );
    final start = _startFileDownload;
    return start == null
        ? timeline
        : TimelineFileDownloadScope(start: start, child: timeline);
  }
}

/// A display generation provides stable row builders across list chrome updates.
final class _TimelineRows {
  const _TimelineRows({
    required this.owner,
    required this.lease,
    required this.generation,
    required this.readBytes,
    required this.onLink,
  });

  final TimelineSessionOwner owner;
  final TimelineDisplayLease lease;
  final int generation;
  final Future<Uint8List> Function(String, String) readBytes;
  final ValueChanged<String> onLink;

  bool isActive() =>
      identical(owner.lease(lease.threadId), lease) &&
      lease.canRead &&
      lease.generation == generation;

  // The file panel can keep reading after scrolling disposes the row.
  Future<Uint8List> readAttachment(String id) async {
    if (!isActive()) throw StateError('Timeline display retired');
    final bytes = await readBytes(lease.threadId, id);
    if (!isActive()) throw StateError('Timeline display retired');
    return bytes;
  }

  Future<AttachmentLocationView?> readLocation(String id) async {
    if (!isActive()) throw StateError('Timeline display retired');
    final location = await owner.client.threadAttachmentLocation(
      lease.threadId,
      id,
    );
    if (!isActive()) throw StateError('Timeline display retired');
    return location;
  }

  void openLink(String raw) {
    if (isActive()) onLink(raw);
  }

  int monotonicMicros() => owner.monotonicMicros;

  void recordLayout(String itemId, int micros) {
    if (isActive()) owner.recordContentLayout(lease, itemId, micros);
  }

  Widget group(TimelineDisplayUnit unit) => CompletionRunConnector(
    unit: unit,
    content: lease,
    images: lease.imageResources,
    readAttachment: readAttachment,
    readLocation: readLocation,
    bodyBuilder: markdown,
    monotonicMicros: monotonicMicros,
    onContentLayout: recordLayout,
  );

  Widget markdown(String id, String text) =>
      _timelineMarkdown(id, text, openLink);

  Widget attachments(ChatItemPresentation item) => TimelineAttachmentsConnector(
    key: ValueKey(item.id),
    item: item,
    resources: lease.imageResources,
    readAttachment: readAttachment,
    readLocation: readLocation,
    isActive: isActive,
  );
}

bool _isSafeLink(String url) => safeExternalWebUrl(url) != null;

Widget _remoteImage(BuildContext context, String url) =>
    TimelineRemoteImageConnector(url: url);

Widget _timelineMarkdown(String id, String text, ValueChanged<String> onLink) =>
    TimelineMarkdown(
      id: id,
      text: text,
      onLink: onLink,
      isSafeLink: _isSafeLink,
      imageBuilder: _remoteImage,
    );
