part of 'studio_api.dart';

Future<frb_attachment_types.BridgeStudioPromptInput> _bridgePromptInput(
  StudioPromptInput input,
) async {
  return frb_attachment_types.BridgeStudioPromptInput(
    inputId: input.inputId,
    text: input.text,
    sessionReferences: input.sessionReferences
        .map(_sessionReferenceToFrb)
        .toList(),
    attachments: await Future.wait(input.attachments.map(_bridgeAttachment)),
  );
}

frb_attachment_types.BridgeSessionReference _sessionReferenceToFrb(
  SessionReference value,
) => frb_attachment_types.BridgeSessionReference(
  threadId: value.threadId,
  title: value.title,
  workspaceId: value.workspaceId,
);

SessionReference _sessionReferenceFromFrb(
  frb_attachment_types.BridgeSessionReference value,
) => SessionReference(
  threadId: value.threadId,
  title: value.title,
  workspaceId: value.workspaceId,
);

Future<frb_attachment_types.BridgeComposerAttachmentSource> _bridgeAttachment(
  AttachmentRef ref,
) => _bridgeAttachmentSource(ref.source);

Future<frb_attachment_types.BridgeComposerAttachmentSource>
_bridgeAttachmentSource(AttachmentSource source) async => switch (source) {
  LocalFileAttachmentSource(:final path, :final securityBookmark) =>
    frb_attachment_types.BridgeComposerAttachmentSource.localFile(
      path: path,
      securityBookmark: securityBookmark,
    ),
  BytesAttachmentSource(:final filename, :final bytes) =>
    frb_attachment_types.BridgeComposerAttachmentSource.bytes(
      filename: filename,
      bytes: bytes,
    ),
  SavedDraftAttachmentSource(:final filename, :final read) =>
    frb_attachment_types.BridgeComposerAttachmentSource.bytes(
      filename: filename,
      bytes: await read(),
    ),
  RemoteUrlAttachmentSource(:final url, :final filename) =>
    frb_attachment_types.BridgeComposerAttachmentSource.remoteUrl(
      url: url,
      filename: filename,
    ),
};

void _observeBackground(Future<void> future) {
  unawaited(future.then<void>((_) {}, onError: (Object _, StackTrace _) {}));
}

/// Adapter-owned layers only. ClientScope owns opening, close attempts and retry.
abstract class _FrbRawResource implements ClientResource {
  _FrbRawResource(this.resourceId);
  @override
  final ClientResourceId resourceId;
  bool stopping = false;
  bool _nativeAcknowledged = false;
  bool _nativeDisposed = false;

  void requestNativeClose();
  Future<void> cancelNative();
  void disposeNative();
  void stopDelivery() {}
  Future<void> closeChildren() async {}
  Future<void> closeDart() async {}

  /// Handle-scoped operations are admitted only while open, before and after
  /// the await. Thread-scoped FRB operations do not use this guard.
  void _checkOpen() {
    if (stopping) throw _conversationClosedFailure;
  }

  Future<T> _guardedCall<R, T>(
    Future<R> Function() call,
    T Function(R value) map,
  ) => FrbStudioTransport._bridgeCall(() async {
    _checkOpen();
    final value = await call();
    _checkOpen();
    return map(value);
  });

  @override
  void requestClose() {
    if (stopping) return;
    stopping = true;
    stopDelivery();
    requestNativeClose();
  }

  Future<void> _joinNative() async {
    if (_nativeAcknowledged) return;
    await cancelNative();
    _nativeAcknowledged = true;
  }

  @override
  Future<void> close() async {
    requestClose();
    // Start every independent child before joining; a failure cannot skip siblings.
    await Future.wait<void>([_joinNative(), Future<void>.sync(closeChildren)]);
    if (!_nativeDisposed) {
      disposeNative();
      _nativeDisposed = true;
    }
    // Never cancel the original Dart subscription before real native ACK/dispose.
    await closeDart();
  }

  @override
  Future<void> retryClose() => close();
}

/// A public port references an entry; it is never that entry's actual resource.
abstract class _FrbPortProxy<R extends _FrbRawResource>
    implements ClientResource {
  _FrbPortProxy(this._entry, this._raw);
  final ClientAcquisition<R> _entry;
  final R _raw;
  @override
  ClientResourceId get resourceId => _entry.resourceId;
  @override
  void requestClose() => _entry.requestClose();
  @override
  Future<void> close() => _entry.close();
  @override
  Future<void> retryClose() => _entry.retryClose();
}

/// Retains a raw pull handle and the existing single-next protocol guard.
base class _FrbRawPull<H, T> extends _FrbRawResource {
  _FrbRawPull(
    super.resourceId,
    H handle,
    this._nextFrame,
    this._request,
    this._cancel,
    this._dispose,
  ) : _handle = handle;
  H? _handle;
  H get handle => _handle as H;
  final Future<T?> Function(H) _nextFrame;
  final void Function(H) _request;
  final Future<void> Function(H) _cancel;
  final void Function(H) _dispose;
  Future<T?>? _reading;

  Future<T?> next() {
    if (stopping) return Future.value(null);
    if (_reading != null) {
      return Future.error(StateError('Observation next is already in flight'));
    }
    final work = FrbStudioTransport._bridgeCall(() => _nextFrame(handle));
    _reading = work;
    unawaited(
      work.then<void>(
        (_) {
          if (identical(_reading, work)) _reading = null;
        },
        onError: (Object _, StackTrace _) {
          if (identical(_reading, work)) _reading = null;
        },
      ),
    );
    return work;
  }

  @override
  void requestNativeClose() => _request(handle);
  @override
  Future<void> cancelNative() =>
      FrbStudioTransport._bridgeCall(() => _cancel(handle));
  @override
  void disposeNative() {
    _dispose(handle);
    _handle = null;
  }

  @override
  Future<void> closeDart() async {
    final pending = _reading;
    if (pending != null) {
      await pending.then<void>((_) {}, onError: (Object _, StackTrace _) {});
    }
  }
}

/// Raw subscription, native ACK and Dart listener are kept in this one entry.
final class _FrbRawEvent<E, T> extends _FrbRawResource {
  _FrbRawEvent(
    super.resourceId,
    frb.BridgeEventSubscription handle,
    this._stream,
    this._convert, {
    this.startupAttempt,
  }) : _handle = handle;
  frb.BridgeEventSubscription? _handle;
  frb.BridgeEventSubscription get handle => _handle!;
  final Stream<E> Function(frb.BridgeEventSubscription) _stream;
  final T? Function(E) _convert;
  final BigInt? startupAttempt;
  final output = StreamController<T>();
  StreamSubscription<E>? _subscription;

  Stream<T> get frames => output.stream;
  void attach({void Function()? onFailure}) {
    if (stopping) return;
    _subscription = _stream(handle).listen(
      (event) {
        if (stopping || output.isClosed) return;
        try {
          final frame = _convert(event);
          if (frame != null && !stopping && !output.isClosed) output.add(frame);
        } catch (error, stack) {
          if (!output.isClosed) {
            output.addError(
              error is ObservationProtocolMismatch
                  ? error
                  : _studioFailure(error),
              stack,
            );
          }
          onFailure?.call();
        }
      },
      onError: (Object error, StackTrace stack) {
        if (!stopping && !output.isClosed) {
          output.addError(_studioFailure(error), stack);
        }
      },
      onDone: () => _observeBackground(output.close()),
    );
  }

  @override
  void stopDelivery() => _observeBackground(output.close());
  @override
  void requestNativeClose() {} // This endpoint has asynchronous cancel only.
  @override
  Future<void> cancelNative() => handle.cancel();
  @override
  void disposeNative() {
    handle.dispose();
    _handle = null;
  }

  @override
  Future<void> closeDart() async {
    final subscription = _subscription;
    if (subscription != null) {
      await subscription.cancel();
      _subscription = null;
    }
  }
}

Future<T> _publishRaw<R extends _FrbRawResource, T>(
  ClientAcquisition<R> entry,
  T Function(R) publish,
) async {
  try {
    final raw = await entry.ready;
    if (raw.stopping) throw const ClientResourceClosed();
    return publish(raw);
  } catch (error, stack) {
    entry.requestClose();
    if (error is ClientResourceClosed) Error.throwWithStackTrace(error, stack);
    Error.throwWithStackTrace(_studioFailure(error), stack);
  }
}

/// 一次早期退出封闭（[StudioTransport.beginRuntimeExit]）的单一 one-shot 结果。
///
/// 成功或「无 owner 跳过」时无 issue；失败/超时保留 typed issue、原始错误与堆栈，供调用方
/// 作为 external issue 继续收尾。同一进程只结算一次：重复 close / dispose / driver 复用同一
/// 结果，绝不重复并行封闭，也绝不延长单一期限。
class _BeginExitOutcome {
  const _BeginExitOutcome.success()
    : issue = null,
      error = null,
      stackTrace = null;

  const _BeginExitOutcome.failed({
    required StudioShutdownIssue this.issue,
    required Object this.error,
    required StackTrace this.stackTrace,
  });

  final StudioShutdownIssue? issue;
  final Object? error;
  final StackTrace? stackTrace;
}

frb.AccountModelInput _manualModelInput(AccountModelCommand model) =>
    frb.AccountModelInput(
      modelId: model.modelId,
      displayName: model.displayName,
      wireApi: model.wireApi,
      contextWindow: model.contextWindow == null
          ? null
          : BigInt.from(model.contextWindow!),
      maxOutputTokens: model.maxOutputTokens == null
          ? null
          : BigInt.from(model.maxOutputTokens!),
    );
frb.AccountSecretInput _secretInput(AccountSecretCommand secret) =>
    switch (secret.action) {
      AccountSecretAction.preserve => const frb.AccountSecretInput.preserve(),
      AccountSecretAction.clear => const frb.AccountSecretInput.clear(),
      AccountSecretAction.replace => frb.AccountSecretInput.replace(
        value: secret.value ?? '',
      ),
    };
frb_accounts.BridgeAccountTextPatch _textPatchInput(AccountTextPatch patch) =>
    switch (patch) {
      AccountTextKeep() => const frb_accounts.BridgeAccountTextPatch.keep(),
      AccountTextSet(:final value) => frb_accounts.BridgeAccountTextPatch.set_(
        value: value,
      ),
      AccountTextRestore() =>
        const frb_accounts.BridgeAccountTextPatch.restore(),
    };

final class _FrbThreadsObservation
    extends
        _FrbPortProxy<
          _FrbRawPull<
            frb_directory_feed.BridgeThreadsObservation,
            ThreadDirectoryFrame
          >
        >
    implements ThreadsObservationHandle {
  _FrbThreadsObservation(super.entry, super.raw);
  @override
  Future<ThreadDirectoryFrame?> next() => _raw.next();
}

final class _FrbThreadObservation
    extends
        _FrbPortProxy<
          _FrbRawPull<
            frb_directory_feed.BridgeThreadObservation,
            ThreadMetadataFrame
          >
        >
    implements ThreadObservationHandle {
  _FrbThreadObservation(super.entry, super.raw);
  @override
  Future<ThreadMetadataFrame?> next() => _raw.next();
}

final class _FrbAccountDomainObservation
    extends
        _FrbPortProxy<
          _FrbRawPull<
            frb_account_feed.BridgeAccountObservation,
            AccountDomainFrame
          >
        >
    implements AccountDomainObservation {
  _FrbAccountDomainObservation(super.entry, super.raw);
  @override
  Future<AccountDomainFrame?> next() => _raw.next();
}

/// DTO 到领域的一次转换：数据层消费 typed 报告，界面只读领域形状。
StudioShutdownReport _shutdownReportFromFrb(
  frb_shutdown.BridgeShutdownReport report,
) {
  return StudioShutdownReport(
    outcome: switch (report.outcome) {
      frb_shutdown.BridgeShutdownOutcome.notStarted =>
        StudioShutdownOutcome.notStarted,
      frb_shutdown.BridgeShutdownOutcome.clean => StudioShutdownOutcome.clean,
      frb_shutdown.BridgeShutdownOutcome.degraded =>
        StudioShutdownOutcome.degraded,
    },
    issues: [
      for (final issue in report.issues)
        StudioShutdownIssue(
          stage: issue.stage,
          code: issue.code,
          message: issue.message,
          retryable: issue.retryable,
          correlationId: issue.correlationId,
        ),
    ],
    resources: List.unmodifiable(report.resources.map(_resourceCloseFromFrb)),
    persistence: switch (report.persistence) {
      frb_shutdown.BridgePendingPersistence_Unknown() =>
        const UnknownStudioPendingPersistence(),
      frb_shutdown.BridgePendingPersistence_Pending(:final count) =>
        PendingStudioPendingPersistence(count: count.toInt()),
      frb_shutdown.BridgePendingPersistence_Drained() =>
        const DrainedStudioPendingPersistence(),
    },
  );
}

StudioResourceCloseReport _resourceCloseFromFrb(
  frb_shutdown.BridgeResourceCloseReport report,
) => StudioResourceCloseReport(
  resource: _shutdownResourceIdFromFrb(report.resource),
  operation: StudioShutdownOperation.values.byName(report.operation.name),
  status: StudioCloseStatus.values.byName(report.status.name),
  release: StudioReleaseState.values.byName(report.release.name),
  blockedBy: List.unmodifiable(
    report.blockedBy.map(_shutdownResourceIdFromFrb),
  ),
  issues: List.unmodifiable(
    report.issues.map(
      (issue) => StudioResourceShutdownIssue(
        code: StudioShutdownIssueCode.values.byName(issue.code.name),
        sourceCode: issue.sourceCode,
        correlationId: issue.correlationId,
        retryable: issue.retryable,
        message: issue.message,
      ),
    ),
  ),
  elapsedMs: report.elapsedMs.toInt(),
  remainingMs: report.remainingMs?.toInt(),
);

StudioShutdownResourceId _shutdownResourceIdFromFrb(
  frb_shutdown.BridgeShutdownResourceId id,
) => StudioShutdownResourceId(
  domain: StudioShutdownResourceDomain.values.byName(id.domain.name),
  ownerId: id.ownerId,
  agentId: id.agentId,
  epoch: id.epoch,
  resourceId: id.resourceId,
);

SshConnectionView _sshConnectionFromFrb(
  frb_ssh_types.SshConnectionSnapshotDto snapshot,
) => SshConnectionView(
  alias: snapshot.alias,
  state: snapshot.state,
  helperVersion: snapshot.helperVersion,
  architecture: snapshot.architecture,
  errorCode: snapshot.errorCode,
  errorMessage: snapshot.errorMessage,
);

final class _SingleFlightCache<T> {
  _SingleFlightCache(this._isUsable);

  final bool Function(T value) _isUsable;
  T? _cached;
  Future<T>? _inFlight;

  Future<T> getOrLoad(Future<T> Function() load) async {
    final cached = _cached;
    if (cached != null) return cached;
    final inFlight = _inFlight;
    if (inFlight != null) return inFlight;
    final future = () async {
      final loaded = await load();
      if (_isUsable(loaded)) {
        _cached = loaded;
      }
      return loaded;
    }();
    _inFlight = future;
    try {
      return await future;
    } finally {
      if (identical(_inFlight, future)) {
        _inFlight = null;
      }
    }
  }
}
