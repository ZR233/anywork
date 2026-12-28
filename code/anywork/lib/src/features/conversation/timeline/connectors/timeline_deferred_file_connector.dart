import 'dart:async';

import 'package:anywork_client/desktop_files.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../domain/timeline_file_download.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/local_file_dialogs.dart';
import 'file_reading_panel.dart';
import 'timeline_file_download.dart';

class TimelineDeferredFileState {
  const TimelineDeferredFileState({
    this.progress,
    this.selecting = false,
    this.completed = false,
    this.paused = false,
    this.busy = false,
    this.savedPath,
    this.error,
    this.onDownload,
    this.onPauseOrResume,
    this.onStop,
    this.onOpenOriginal,
    this.onRevealOriginal,
    this.onOpenIndependentCopy,
    this.onCopyFile,
    this.onRevealSaved,
    this.onOpenSaved,
  });

  final double? progress;
  final bool selecting;
  final bool completed;
  final bool paused;
  final bool busy;
  final String? savedPath;
  final String? error;
  final VoidCallback? onDownload;
  final VoidCallback? onPauseOrResume;
  final VoidCallback? onStop;
  final VoidCallback? onOpenOriginal;
  final VoidCallback? onRevealOriginal;
  final VoidCallback? onOpenIndependentCopy;
  final VoidCallback? onCopyFile;
  final VoidCallback? onRevealSaved;
  final VoidCallback? onOpenSaved;
}

class TimelineDeferredFileConnector extends StatefulWidget {
  const TimelineDeferredFileConnector({
    super.key,
    required this.itemId,
    required this.index,
    required this.filename,
    required this.size,
    required this.isActive,
    required this.builder,
  });

  final String itemId;
  final int index;
  final String filename;
  final int size;
  final bool Function() isActive;
  final Widget Function(TimelineDeferredFileState) builder;

  @override
  State<TimelineDeferredFileConnector> createState() =>
      _TimelineDeferredFileConnectorState();
}

class _DownloadAttempt {
  _DownloadAttempt(this.transfer, this.destination);

  final TimelineFileDownload transfer;
  final String destination;
  StreamSubscription<int>? subscription;
  Future<void>? stopping;
  int written = 0;
  bool paused = false;
  bool changingPause = false;
}

class _TimelineDeferredFileConnectorState
    extends State<TimelineDeferredFileConnector> {
  TimelineFileDownloadScope? _scope;
  Object? _selection;
  _DownloadAttempt? _attempt;
  int _generation = 0;
  bool _busy = false;
  bool _completed = false;
  String? _savedPath;
  String? _error;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final next = TimelineFileDownloadScope.maybeOf(context);
    if (_scope?.start != next?.start ||
        _scope?.links?.files != next?.links?.files ||
        _scope?.links?.threadId != next?.links?.threadId ||
        _scope?.links?.base != next?.links?.base ||
        _scope?.pickSavePath != next?.pickSavePath) {
      _retire();
    }
    _scope = next;
  }

  @override
  void didUpdateWidget(covariant TimelineDeferredFileConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.itemId != oldWidget.itemId ||
        widget.index != oldWidget.index ||
        widget.filename != oldWidget.filename ||
        widget.size != oldWidget.size ||
        !widget.isActive()) {
      _retire();
    }
  }

  @override
  void dispose() {
    _retire();
    super.dispose();
  }

  void _retire() {
    ++_generation;
    _selection = null;
    final attempt = _attempt;
    _attempt = null;
    _busy = false;
    _completed = false;
    _savedPath = null;
    _error = null;
    if (attempt != null) {
      unawaited(attempt.subscription?.cancel());
      if (attempt.stopping == null) unawaited(_stop(attempt));
    }
  }

  bool _owns(_DownloadAttempt attempt) =>
      mounted && identical(_attempt, attempt);

  bool _currentSelection(Object selection) =>
      mounted && identical(_selection, selection) && widget.isActive();

  Future<void> _download() async {
    final scope = _scope;
    if (scope == null ||
        _busy ||
        _selection != null ||
        _attempt != null ||
        !widget.isActive()) {
      return;
    }
    final selection = Object();
    setState(() {
      _selection = selection;
      _completed = false;
      _savedPath = null;
      _error = null;
    });
    try {
      final path = await (scope.pickSavePath ?? pickLocalSavePath)(
        widget.filename,
      );
      if (path == null || !_currentSelection(selection)) return;
      final attempt = _DownloadAttempt(
        scope.start(
          itemId: widget.itemId,
          index: widget.index,
          destination: path,
        ),
        path,
      );
      setState(() => _attempt = attempt);
      unawaited(_observeFinished(attempt));
      attempt.subscription = attempt.transfer.progress.listen(
        (written) {
          if (_owns(attempt) && widget.isActive()) {
            setState(() => attempt.written = written);
          }
        },
        onError: (Object _, StackTrace _) {
          // The transfer's terminal failure is reported through finished.
        },
      );
    } catch (error) {
      if (_currentSelection(selection)) setState(() => _error = '$error');
    } finally {
      if (mounted && identical(_selection, selection)) {
        setState(() => _selection = null);
      }
    }
  }

  Future<void> _observeFinished(_DownloadAttempt attempt) async {
    Object? failure;
    try {
      await attempt.transfer.finished;
    } catch (error) {
      failure = error;
    }
    // Stop may still be cleaning up when the transfer reports its termination.
    final stopping = attempt.stopping;
    var stopped = false;
    if (stopping != null) {
      try {
        await stopping;
        stopped = true;
      } catch (_) {
        // A failed stop does not suppress an independent transfer failure.
      }
    }
    if (!_owns(attempt)) return;
    unawaited(attempt.subscription?.cancel());
    setState(() {
      _attempt = null;
      _completed = widget.isActive() && failure == null;
      _savedPath = widget.isActive() && failure == null
          ? attempt.destination
          : null;
      _error = widget.isActive() && !stopped && failure != null
          ? '$failure'
          : null;
    });
  }

  Future<void> _runLocalSavedAction(
    Future<void> Function(String path, {required bool Function() isActive}) run,
  ) async {
    final path = _savedPath;
    if (path == null || _busy || !widget.isActive()) return;
    final generation = _generation;
    bool current() => mounted && generation == _generation && widget.isActive();
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await run(path, isActive: current);
    } catch (error) {
      if (current()) setState(() => _error = '$error');
    } finally {
      _finishAction(generation);
    }
  }

  // Deactivation cancels side effects, not cleanup of this row's own spinner.
  void _finishAction(int generation) {
    if (mounted && generation == _generation) setState(() => _busy = false);
  }

  Future<void> _runWorkspaceAction(
    WorkspaceLinks links,
    DesktopAction action,
  ) async {
    if (_busy || _attempt != null || _selection != null || !widget.isActive()) {
      return;
    }
    final generation = _generation;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await links.external(
        context,
        action,
        receipt: (itemId: widget.itemId, index: widget.index),
      );
    } finally {
      _finishAction(generation);
    }
  }

  Future<void> _copyFile(WorkspaceLinks links) async {
    if (_busy || _attempt != null || _selection != null || !widget.isActive()) {
      return;
    }
    final generation = _generation;
    bool current() =>
        mounted &&
        generation == _generation &&
        widget.isActive() &&
        links.active();
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final local = await links.fetchCopyFilePath(
        receipt: (itemId: widget.itemId, index: widget.index),
      );
      if (!current()) return;
      if (local == null) throw StateError('未返回可用本机副本');
      final copied = await copyLocalFileToClipboard(local, isActive: current);
      if (copied &&
          mounted &&
          generation == _generation &&
          widget.isActive() &&
          links.active()) {
        ScaffoldMessenger.maybeOf(context)?.showSnackBar(
          SnackBar(content: Text(context.l10n.timelineFileCopied)),
        );
      }
    } catch (error) {
      if (current()) {
        setState(() => _error = '$error');
        if (!mounted) return;
        ScaffoldMessenger.maybeOf(context)?.showSnackBar(
          SnackBar(
            content: Text('${context.l10n.timelineFileCopyFailed}\n$error'),
          ),
        );
      }
    } finally {
      _finishAction(generation);
    }
  }

  Future<void> _togglePause(_DownloadAttempt attempt) async {
    if (!_owns(attempt) ||
        !widget.isActive() ||
        attempt.changingPause ||
        attempt.stopping != null) {
      return;
    }
    setState(() {
      attempt.changingPause = true;
      _error = null;
    });
    try {
      if (attempt.paused) {
        await attempt.transfer.resume();
      } else {
        await attempt.transfer.pause();
      }
      if (_owns(attempt)) setState(() => attempt.paused = !attempt.paused);
    } catch (error) {
      if (_owns(attempt)) setState(() => _error = '$error');
    } finally {
      if (_owns(attempt)) setState(() => attempt.changingPause = false);
    }
  }

  Future<void> _stop(_DownloadAttempt attempt) async {
    if (attempt.stopping != null) return;
    final stopping = Future<void>.sync(attempt.transfer.stop);
    attempt.stopping = stopping;
    if (_owns(attempt)) setState(() => _error = null);
    try {
      await stopping;
    } catch (error) {
      attempt.stopping = null;
      if (_owns(attempt)) setState(() => _error = '$error');
    }
  }

  @override
  Widget build(BuildContext context) {
    final attempt = _attempt;
    final active = widget.isActive();
    final links = _scope?.links;
    final canWorkspace =
        links != null &&
        active &&
        !_busy &&
        attempt == null &&
        _selection == null;
    VoidCallback? workspaceAction(DesktopAction action) => !canWorkspace
        ? null
        : () => unawaited(_runWorkspaceAction(links, action));
    final hasSaved = _completed && _savedPath != null && active && !_busy;
    return widget.builder(
      TimelineDeferredFileState(
        progress: attempt == null
            ? null
            : widget.size == 0
            ? 0
            : attempt.written.clamp(0, widget.size) / widget.size,
        selecting: _selection != null,
        completed: _completed,
        paused: attempt?.paused ?? false,
        busy: _busy,
        savedPath: _completed ? _savedPath : null,
        error: _error,
        onDownload:
            active &&
                !_busy &&
                _scope != null &&
                attempt == null &&
                _selection == null
            ? () => unawaited(_download())
            : null,
        onPauseOrResume:
            active &&
                !_busy &&
                attempt != null &&
                !attempt.changingPause &&
                attempt.stopping == null
            ? () => unawaited(_togglePause(attempt))
            : null,
        onStop: active && attempt != null && attempt.stopping == null
            ? () => unawaited(_stop(attempt))
            : null,
        onOpenOriginal: workspaceAction(DesktopAction.open),
        onRevealOriginal: workspaceAction(DesktopAction.reveal),
        onOpenIndependentCopy: workspaceAction(DesktopAction.copy),
        onCopyFile: canWorkspace ? () => unawaited(_copyFile(links)) : null,
        onRevealSaved: hasSaved
            ? () => unawaited(_runLocalSavedAction(revealLocalFile))
            : null,
        onOpenSaved: hasSaved
            ? () => unawaited(_runLocalSavedAction(openLocalFile))
            : null,
      ),
    );
  }
}
