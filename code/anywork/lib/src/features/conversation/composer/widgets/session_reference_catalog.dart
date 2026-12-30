import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/observe_client.dart';
import '../../../../presentation/providers/project_store.dart';
import '../../../../presentation/providers/recovery_store.dart';
import '../../../../presentation/providers/thread_directory_store.dart';
import '../../../../presentation/providers/use_client_resource.dart';
import '../../../../shared/session_reference_widgets.dart';

typedef _Page = (DirectoryQuery, DirectoryWindow);

final _demand = Provider.autoDispose
    .family<DirectoryObservation<ThreadDirectoryFrame>, _Page>((ref, page) {
      final client = ref.watch(anyworkClientProvider);
      return useClientResource(
        ref,
        () => client.threadDirectory.observeThreads(page.$1, page.$2),
        owner: 'session-reference-completion',
      );
    });

final _pageState = Provider.autoDispose
    .family<DirectoryObservationState<ThreadDirectoryFrame>, _Page>((
      ref,
      page,
    ) {
      final demand = ref.watch(_demand(page));
      return observeClient(ref, demand.state, (_) => ref.invalidateSelf());
    });

/// Borrows bounded live directory windows, not the sidebar's painted rows.
/// Changing target/query unmounts the exact old demand before accepting results.
class SessionReferenceCatalog extends ConsumerStatefulWidget {
  const SessionReferenceCatalog({
    required this.query,
    required this.workspaceId,
    required this.threadId,
    required this.builder,
    super.key,
  });
  final String? query;
  final String workspaceId;
  final String? threadId;
  final Widget Function(SessionReferenceOptions) builder;
  @override
  ConsumerState<SessionReferenceCatalog> createState() => _ReferencePageState();
}

class _ReferencePageState extends ConsumerState<SessionReferenceCatalog> {
  // Page identity, not retained directory data. Exhaust the preferred project
  // once, then page other projects without repeating the preferred rows.
  final _boundaries = <(bool local, String? before)>[(true, null)];
  int _generation = 0;

  @override
  void didUpdateWidget(covariant SessionReferenceCatalog oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.query != widget.query ||
        oldWidget.workspaceId != widget.workspaceId ||
        oldWidget.threadId != widget.threadId) {
      _generation++;
      _boundaries
        ..clear()
        ..add((true, null));
    }
  }

  @override
  Widget build(BuildContext context) {
    final query = widget.query;
    if (query == null) return widget.builder(const SessionReferenceOptions());
    final search = query.isEmpty ? null : query;
    final boundary = _boundaries.last;
    final target = (widget.workspaceId, widget.threadId);
    final generation = _generation;
    bool currentPage() =>
        mounted &&
        generation == _generation &&
        widget.query == query &&
        (widget.workspaceId, widget.threadId) == target &&
        _boundaries.last == boundary;
    final page = (
      DirectoryQuery(
        workspaceId: boundary.$1 ? widget.workspaceId : null,
        search: search,
      ),
      DirectoryWindow(before: boundary.$2),
    );
    final directory = ref.watch(_pageState(page));
    final projects =
        ref.watch(projectStoreProvider).projects?.values ?? const [];
    final recovery = ref.watch(recoveryStoreProvider).value?.values ?? const [];
    final candidates = <SessionReferenceCandidate>[];
    final seen = <String>{};
    var metadataLoading = false;
    Object? metadataError;
    final failedMetadata = <String>[];
    for (final id in directory.frame?.threadIds ?? const <String>[]) {
      if (!seen.add(id) || id == widget.threadId) continue;
      final state = ref.watch(threadMetadataStoreProvider(id));
      metadataLoading |= state.isLoading;
      metadataError ??= state.error;
      if (state.error != null) failedMetadata.add(id);
      final row = state.frame?.row;
      if (state.error != null ||
          state.closed ||
          row == null ||
          !row.isRootRow ||
          row.archived ||
          row.backend is! NativeAgentBackendView ||
          (boundary.$1 != (row.workspaceId == widget.workspaceId)) ||
          recoveryIssueBlockingAccess(
                recovery,
                workspaceId: row.workspaceId,
                threadId: row.threadId,
              ) !=
              null) {
        continue;
      }
      final project = projects
          .where((p) => p.id == row.workspaceId)
          .firstOrNull;
      candidates.add(
        SessionReferenceCandidate(
          reference: SessionReference(
            threadId: row.threadId,
            title: row.title,
            workspaceId: row.workspaceId,
          ),
          projectName: project?.isStandalone == true
              ? context.l10n.sidebarStandaloneSessions
              : project?.name ?? context.l10n.sessionReferenceUnknownProject,
          updatedAt: row.directorySortTime,
        ),
      );
    }
    // The server owns recency/order. Each phase displays one exact bounded page.
    final error = directory.error ?? metadataError;
    final cursor = directory.frame?.nextCursor;
    final next = cursor != null
        ? (boundary.$1, cursor)
        : boundary.$1 && directory.frame != null
        ? (false, null)
        : null;
    final project = projects
        .where((p) => p.id == widget.workspaceId)
        .firstOrNull;
    return widget.builder(
      SessionReferenceOptions(
        candidates: candidates,
        groupLabel: boundary.$1
            ? project?.isStandalone == true
                  ? context.l10n.sidebarStandaloneSessions
                  : project?.name ?? context.l10n.sessionReferenceCurrentProject
            : context.l10n.sessionReferenceOtherProjects,
        loading: directory.isLoading || metadataLoading,
        error: error,
        onRetry: () {
          if (currentPage()) unawaited(_retry(page, failedMetadata));
        },
        onNext: next == null
            ? null
            : () {
                if (currentPage()) {
                  setState(() => _boundaries.add(next));
                }
              },
        onPrevious: _boundaries.length <= 1
            ? null
            : () {
                if (currentPage()) {
                  setState(_boundaries.removeLast);
                }
              },
      ),
    );
  }

  Future<void> _retry(_Page page, List<String> metadataIds) async {
    try {
      await Future.wait([
        ref.read(_demand(page)).refresh(),
        for (final id in metadataIds)
          ref.read(threadMetadataDemandProvider(id)).refresh(),
      ]);
    } catch (error, stack) {
      FlutterError.reportError(
        FlutterErrorDetails(
          exception: error,
          stack: stack,
          library: 'session reference directory',
        ),
      );
    }
  }
}

Map<String, String> sessionReferenceProjectNames(
  BuildContext context,
  WidgetRef ref,
) => {
  for (final project
      in ref.watch(projectStoreProvider).projects?.values ??
          const <StudioProject>[])
    project.id: project.isStandalone
        ? context.l10n.sidebarStandaloneSessions
        : project.name,
};
