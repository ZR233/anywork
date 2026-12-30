part of 'studio_api.dart';

// The Client owns observation disposal. This adapter owns no registry, producer,
// replay cache or second runtime, and never turns local release into a command.
class FrbAcpBusinessPort implements acp_business.AcpBusinessPort {
  const FrbAcpBusinessPort({required this.ensureReady});

  final Future<void> Function() ensureReady;

  @override
  Future<AcpAgentInfoSnapshot> readAgentInfo(
    acp_business.AcpSessionTargetView target,
  ) async {
    await ensureReady();
    final snapshot = await _acpBusinessCall(
      () => frb_agent_info.studioReadAcpAgentInfo(
        target: acp_mapper.acpTargetToFrb(target),
      ),
    );
    return _acpAgentInfoSnapshotFromFrb(snapshot);
  }

  @override
  Future<acp_business.AcpSessionObservationPort> open(
    acp_business.OpenAcpSessionRequestView request,
  ) async {
    final wire = acp_mapper.acpOpenToFrb(request);
    await ensureReady();
    return _FrbAcpBusinessObservation(
      await _acpBusinessCall(
        () => frb_acp_business.openAcpSession(request: wire),
        command: 'open',
      ),
    );
  }

  @override
  Future<acp_business.AcpPreparedComposer> prepareComposer(
    acp_business.AcpComposerRequest request,
  ) async {
    await ensureReady();
    final handle = await _acpBusinessCall(
      () => frb_acp_business.prepareAcpComposer(
        target: acp_mapper.acpTargetToFrb(request.target),
        operationId: request.operationId,
      ),
      command: 'prepareComposer',
    );
    return _FrbAcpPreparedComposer(handle, request);
  }

  @override
  Future<acp_business.AcpRunIdView> prompt(
    acp_business.AcpPromptRequestView request,
  ) async {
    final wire = frb_acp_types.BridgeAcpPromptRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      content: request.content.map(acp_mapper.acpContentToFrb).toList(),
    );
    await ensureReady();
    return acp_mapper.acpRunFromFrb(
      await _acpBusinessCall(
        () => frb_acp_business.promptAcpSession(request: wire),
        command: 'prompt',
      ),
    );
  }

  @override
  Future<acp_business.AcpRunIdView> replace(
    acp_business.AcpReplaceRequestView request,
  ) async {
    final wire = frb_acp_types.BridgeAcpReplaceRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      run: acp_mapper.acpRunToFrb(request.run),
      content: request.content.map(acp_mapper.acpContentToFrb).toList(),
    );
    await ensureReady();
    return acp_mapper.acpRunFromFrb(
      await _acpBusinessCall(
        () => frb_acp_business.replaceAcpSession(request: wire),
        command: 'replace',
      ),
    );
  }

  @override
  Future<void> interrupt(acp_business.AcpInterruptRequestView request) async {
    final wire = frb_acp_types.BridgeAcpInterruptRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      run: acp_mapper.acpRunToFrb(request.run),
    );
    await ensureReady();
    await _acpBusinessCall(
      () => frb_acp_business.interruptAcpSession(request: wire),
      command: 'interrupt',
    );
  }

  @override
  Future<void> configure(acp_business.AcpConfigureRequestView request) async {
    final wire = frb_acp_types.BridgeAcpConfigureRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      configId: frb_acp_types.BridgeAcpConfigId(value: request.configId.value),
      value: acp_mapper.acpConfigValueToFrb(request.value),
    );
    await ensureReady();
    await _acpBusinessCall(
      () => frb_acp_business.configureAcpSession(request: wire),
      command: 'configure',
    );
  }

  @override
  Future<void> setMode(acp_business.AcpSetModeRequestView request) async {
    final wire = frb_acp_types.BridgeAcpSetModeRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      modeId: frb_acp_types.BridgeAcpModeId(value: request.modeId.value),
    );
    await ensureReady();
    await _acpBusinessCall(
      () => frb_acp_business.setAcpSessionMode(request: wire),
      command: 'setMode',
    );
  }

  @override
  Future<acp_business.AcpWorkflowStateView> setThreadMode(
    acp_business.AcpSetThreadModeRequestView request,
  ) async {
    final wire = frb_acp_types.BridgeAcpSetThreadModeRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      modeId: request.modeId,
    );
    await ensureReady();
    final state = await _acpBusinessCall(
      () => frb_acp_business.setAcpThreadMode(request: wire),
      command: 'setThreadMode',
    );
    return acp_mapper.acpWorkflowStateFromFrb(state);
  }

  @override
  Future<void> answerPermission(
    acp_business.AcpPermissionAnswerRequestView request,
  ) async {
    final wire = frb_acp_types.BridgeAcpPermissionAnswerRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      permissionId: frb_acp_types.BridgeAcpPermissionId(
        instance: request.permissionId.instance,
        sequence: request.permissionId.sequence,
      ),
      optionId: request.optionId == null
          ? null
          : frb_acp_types.BridgeAcpPermissionOptionId(
              value: request.optionId!.value,
            ),
      rememberForSession: request.rememberForSession,
    );
    await ensureReady();
    await _acpBusinessCall(
      () => frb_acp_business.answerAcpPermission(request: wire),
      command: 'answerPermission',
    );
  }

  @override
  Future<void> answerHostInteraction(
    acp_business.AcpHostInteractionAnswerRequestView request,
  ) async {
    final wire = frb_acp_types.BridgeAcpHostInteractionAnswerRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      interactionId: request.interactionId,
      answer: acp_mapper.acpHostInteractionAnswerToFrb(request.answer),
    );
    await ensureReady();
    await _acpBusinessCall(
      () => frb_acp_business.answerAcpHostInteraction(request: wire),
      command: 'answerHostInteraction',
    );
  }

  @override
  Future<acp_business.AcpListSessionsResponseView> list(
    acp_business.AcpListRequestView request,
  ) async {
    final wire = frb_acp_types.BridgeAcpListRequest(
      target: acp_mapper.acpTargetToFrb(request.target),
      cwd: request.request.cwd,
      cursor: request.request.cursor,
      meta: acp_mapper.acpMetaToFrb(request.request.meta),
    );
    await ensureReady();
    return acp_mapper.acpListFromFrb(
      await _acpBusinessCall(
        () => frb_acp_business.listAcpSessions(request: wire),
      ),
    );
  }

  @override
  Future<acp_business.AcpComposerReceipt?> readComposerReceipt(
    acp_business.AcpSessionTargetView target,
    String operationId,
  ) async {
    final wire = acp_mapper.acpTargetToFrb(target);
    await ensureReady();
    final receipt = await _acpBusinessCall(
      () => frb_acp_business.readAcpComposerReceipt(
        target: wire,
        operationId: operationId,
      ),
      command: 'readComposerReceipt',
    );
    return receipt == null ? null : _acpComposerReceiptFromFrb(receipt);
  }

  @override
  Future<acp_business.AcpBusinessSnapshotView> snapshot(
    acp_business.AcpSessionTargetView target,
  ) async {
    final wire = acp_mapper.acpTargetToFrb(target);
    await ensureReady();
    return acp_mapper.acpSnapshotFromFrb(
      await _acpBusinessCall(
        () => frb_acp_business.acpSessionSnapshot(target: wire),
      ),
    );
  }

  @override
  Future<acp_business.AcpBusinessCloseView> closeMember(
    acp_business.AcpSessionTargetView target,
  ) async {
    final wire = acp_mapper.acpTargetToFrb(target);
    await ensureReady();
    return acp_mapper.acpCloseFromFrb(
      await _acpBusinessCall(
        () => frb_acp_business.closeAcpSession(target: wire),
        command: 'closeMember',
      ),
    );
  }
}

Object _acpBusinessError(frb_acp_types.BridgeAcpBusinessError error) =>
    switch (error) {
      frb_acp_types.BridgeAcpBusinessError_Runtime(:final field0) =>
        _studioFailure(field0),
      frb_acp_types.BridgeAcpBusinessError_Business(:final field0) =>
        acp_mapper.acpFailureFromFrb(field0),
      frb_acp_types.BridgeAcpBusinessError_Unsupported(:final typeName) =>
        acp_business.AcpUnsupportedPayload(typeName),
    };

final class _FrbAcpPreparedComposer
    implements acp_business.AcpPreparedComposer {
  _FrbAcpPreparedComposer(this._handle, this._request);

  frb_acp_business.BridgeAcpPreparedComposer? _handle;
  final acp_business.AcpComposerRequest _request;
  bool _submitting = false;

  @override
  Future<acp_business.AcpComposerReceipt> submit() async {
    final handle = _handle;
    if (handle == null || _submitting) {
      throw acp_business.AcpBusinessFailureView(
        kind: acp_business.AcpBusinessFailureKindView.busy,
        message: 'The prepared ACP submission is no longer available',
      );
    }
    _submitting = true;
    try {
      final attachments = await Future.wait(
        _request.attachments.map(_bridgeAttachment),
      );
      final expectedRun = _request.expectedActiveRun;
      final receipt = await _acpBusinessCall(
        () => handle.submitWithExpectedRun(
          text: _request.text,
          attachments: attachments,
          sessionReferences: _request.sessionReferences
              .map(_sessionReferenceToFrb)
              .toList(),
          expectedActiveRun: expectedRun == null
              ? null
              : acp_mapper.acpRunToFrb(expectedRun),
        ),
        command: 'submitComposer',
      );
      return _acpComposerReceiptFromFrb(receipt);
    } on acp_business.AcpBusinessFailureView {
      rethrow;
    } catch (error, stack) {
      // A failed response is not permission to send again. Look up only this
      // original operation while its qualified instance is still reachable.
      try {
        final receipt = await _acpBusinessCall(
          handle.acceptedReceipt,
          command: 'readComposerReceipt',
        );
        if (receipt != null) return _acpComposerReceiptFromFrb(receipt);
      } catch (_) {
        // Keep the original uncertainty (and its diagnostic) if the read fails.
      }
      Error.throwWithStackTrace(error, stack);
    } finally {
      _dispose();
    }
  }

  @override
  Future<bool> cancel() async {
    final handle = _handle;
    if (handle == null) return false;
    final cancelled = await _acpBusinessCall(
      handle.cancel,
      command: 'cancelComposer',
    );
    if (cancelled && !_submitting) _dispose();
    return cancelled;
  }

  void _dispose() {
    final handle = _handle;
    _handle = null;
    handle?.dispose();
  }
}

Future<T> _acpBusinessCall<T>(
  Future<T> Function() call, {
  String? command,
}) async {
  try {
    return await call();
  } on frb_acp_types.BridgeAcpBusinessError catch (error, stack) {
    Error.throwWithStackTrace(_acpBusinessError(error), stack);
  } on frb.BridgeError catch (error, stack) {
    Error.throwWithStackTrace(_studioFailure(error), stack);
  } catch (error, stack) {
    // A known RPC/business rejection is never an unknown outcome. Only bridge
    // execution failures after dispatch qualify; local programming errors and
    // read/cleanup errors retain their identity and are never retried here.
    if (command != null &&
        (error is PanicException || error is AnyhowException)) {
      Error.throwWithStackTrace(
        acp_business.AcpCommandOutcomeUnknown(command: command, cause: error),
        stack,
      );
    }
    rethrow;
  }
}

class _FrbAcpBusinessObservation
    implements acp_business.AcpSessionObservationPort {
  _FrbAcpBusinessObservation(this._handle);
  final frb_acp_feed.BridgeAcpSessionObservation _handle;
  bool _disposed = false;

  @override
  Future<acp_business.AcpSessionFrameView?> next() async {
    if (_disposed) return null;
    final frame = await _acpBusinessCall(_handle.next);
    return frame == null ? null : acp_mapper.acpFrameFromFrb(frame);
  }

  @override
  void requestClose() {
    if (_disposed) return;
    try {
      _handle.requestClose();
    } on frb_acp_types.BridgeAcpBusinessError catch (error, stack) {
      Error.throwWithStackTrace(_acpBusinessError(error), stack);
    } on frb.BridgeError catch (error, stack) {
      Error.throwWithStackTrace(_studioFailure(error), stack);
    }
  }

  @override
  Future<void> close() async {
    if (_disposed) return;
    await _acpBusinessCall(_handle.close);
    if (!_disposed) {
      _disposed = true;
      _handle.dispose();
    }
  }
}

acp_business.AcpComposerReceipt _acpComposerReceiptFromFrb(
  frb_acp_types.BridgeAcpComposerReceipt receipt,
) => acp_business.AcpComposerReceipt(
  operationId: receipt.operationId,
  targetInstance: receipt.targetInstance,
  run: acp_mapper.acpRunFromFrb(receipt.run),
  submittedPresentation: [
    for (final item in receipt.submittedPresentation)
      acp_business.AcpSubmittedAttachment(
        slot: item.slot,
        filename: item.filename,
        mediaType: item.mediaType,
        delivery:
            acp_business.AcpAttachmentDelivery.values[item.delivery.index],
        fallbackReason: item.fallbackReason == null
            ? null
            : acp_business.AcpAttachmentFallbackReason.values[item
                  .fallbackReason!
                  .index],
        previewAttachmentId: item.previewAttachmentId,
        domain: item.domain == null
            ? null
            : AttachmentDomain.values[item.domain!.index],
        location: item.location,
      ),
  ],
);
