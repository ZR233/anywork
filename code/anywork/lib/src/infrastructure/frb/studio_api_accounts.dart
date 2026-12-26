part of 'studio_api.dart';

/// Native & ACP account, catalog, auth, install, detection, and profile adapters.
mixin _FrbAccountsTransport {
  Future<void> _ensureReady();
  Future<ClientAcquisition<_FrbRawPull<H, T>>> _openPullObservation<H, F, T>({
    required String scopeName,
    required ClientResourceId resourceId,
    required Future<H> Function() open,
    required Future<F?> Function(H handle) next,
    required void Function(H handle) requestClose,
    required Future<void> Function(H handle) close,
    required void Function(H handle) dispose,
    required T Function(F frame) mapFrame,
  });

  Future<T> _callAccountsBridge<T>(Future<T> Function() action) =>
      FrbStudioTransport._bridgeCall(action);

  Future<AccountDomainObservation> openAccountObservation(
    AccountObservationTarget target, {
    required ClientResourceId resourceId,
  }) async {
    final entry = await _openPullObservation(
      scopeName: 'account-observation',
      resourceId: resourceId,
      open: () => frb_account_feed.openAccountObservation(
        target: _accountTargetToFrb(target),
      ),
      next: (handle) => handle.next(),
      mapFrame: _accountFrameFromFrb,
      requestClose: (handle) => handle.requestClose(),
      close: (handle) => handle.close(),
      dispose: (handle) => handle.dispose(),
    );
    return _FrbAccountDomainObservation(entry, await entry.ready);
  }

  Future<AccountDomainFrame> readAccountDomain(
    AccountObservationTarget target,
  ) async {
    await _ensureReady();
    return _accountFrameFromFrb(
      await _callAccountsBridge(
        () => frb_account_feed.readAccountDomain(
          target: _accountTargetToFrb(target),
        ),
      ),
    );
  }

  Future<ChatGptLoginCommandReply> startChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
    required bool confirmLegacyRebind,
    required bool requestPlanConsent,
  }) async {
    await _ensureReady();
    return _chatGptLoginCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb_account_chatgpt.startChatgptLogin(
          loginId: loginId,
          editorId: editorId,
          accountId: accountId,
          confirmLegacyRebind: confirmLegacyRebind,
          requestPlanConsent: requestPlanConsent,
        ),
      ),
    );
  }

  Future<void> discardChatGptPendingRegistration(String accountId) async {
    await _ensureReady();
    await _callAccountsBridge(
      () => frb_account_chatgpt.discardChatgptPendingRegistration(
        accountId: accountId,
      ),
    );
  }

  Future<ChatGptSignOutResult> signOutChatGpt(String accountId) async {
    await _ensureReady();
    final result = await _callAccountsBridge(
      () => frb_account_chatgpt.signOutChatgpt(accountId: accountId),
    );
    return switch (result) {
      frb_chatgpt.BridgeChatGptSignOutResult.remoteConfirmed =>
        ChatGptSignOutResult.remoteConfirmed,
      frb_chatgpt.BridgeChatGptSignOutResult.localOnly =>
        ChatGptSignOutResult.localOnly,
    };
  }

  Future<ChatGptLoginCommandReply> cancelChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
  }) async {
    await _ensureReady();
    return _chatGptLoginCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb_account_chatgpt.cancelChatgptLogin(
          loginId: loginId,
          editorId: editorId,
          accountId: accountId,
        ),
      ),
    );
  }

  Future<SettingsCommandReply> patchAccount(
    int revision,
    PatchAccountCommand command, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb_account_commands.patchAccount(
          operationId: operationId.value,
          expectedSettingsRevision: BigInt.from(revision),
          accountId: command.identity.accountId,
          input: frb_accounts.BridgePatchAccountInput(
            enabled: command.enabled,
            authentication: _accountAuthenticationIntentToFrb(
              command.authentication,
            ),
            name: _textPatchInput(command.name),
            baseUrl: _textPatchInput(command.baseUrl),
            templateId: _textPatchInput(command.templateId),
            protocol: _textPatchInput(command.protocol),
            secret: _secretInput(command.secret),
            customModels: switch (command.customModels) {
              AccountModelsKeep() =>
                const frb_accounts.BridgeAccountModelsPatch.keep(),
              AccountModelsRestore() =>
                const frb_accounts.BridgeAccountModelsPatch.restore(),
              AccountModelsSet(:final models) =>
                frb_accounts.BridgeAccountModelsPatch.set_(
                  models: models.map(_manualModelInput).toList(),
                ),
            },
            responseIdleTimeoutSecs: switch (command.responseIdleTimeoutSecs) {
              ResponseIdleTimeoutKeep() =>
                const frb_accounts.BridgeResponseIdleTimeoutPatch.keep(),
              ResponseIdleTimeoutRestore() =>
                const frb_accounts.BridgeResponseIdleTimeoutPatch.restore(),
              ResponseIdleTimeoutSet(:final value) =>
                frb_accounts.BridgeResponseIdleTimeoutPatch.set_(
                  value: BigInt.from(value),
                ),
            },
            remoteCompactionPolicy: command.remoteCompactionPolicy == null
                ? null
                : _remoteCompactionPolicyToFrb(command.remoteCompactionPolicy!),
          ),
        ),
      ),
    );
  }

  Future<SettingsCommandReply> setAccountModelAutoCompact(
    int revision,
    AccountModelIdentity identity,
    AutoCompactIntent intent, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb_account_commands.setAccountModelAutoCompact(
          operationId: operationId.value,
          expectedSettingsRevision: BigInt.from(revision),
          accountId: identity.accountId,
          modelId: identity.modelId,
          intent: switch (intent) {
            SetAutoCompactLimit(:final limit) =>
              frb_accounts.BridgeAutoCompactIntent.set_(
                limit: BigInt.from(limit),
              ),
            ClearAutoCompactLimit() =>
              const frb_accounts.BridgeAutoCompactIntent.clear(),
          },
        ),
      ),
    );
  }

  Future<SettingsCommandReply> setAccountModelConnection(
    int revision,
    AccountModelIdentity identity,
    ModelConnectionIntent intent, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb_account_commands.setAccountModelConnection(
          operationId: operationId.value,
          expectedSettingsRevision: BigInt.from(revision),
          accountId: identity.accountId,
          modelId: identity.modelId,
          intent: switch (intent) {
            SetModelConnection(:final mode) =>
              frb_accounts.BridgeModelConnectionIntent.set_(
                mode: switch (mode) {
                  AccountConnectionMode.http =>
                    frb_accounts.BridgeAccountConnectionMode.http,
                  AccountConnectionMode.webSocket =>
                    frb_accounts.BridgeAccountConnectionMode.webSocket,
                },
              ),
            ClearModelConnection() =>
              const frb_accounts.BridgeModelConnectionIntent.clear(),
          },
        ),
      ),
    );
  }

  Future<ModelSyncAdmission> syncAccountModels(
    NativeAccountIdentity identity, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final reply = await _callAccountsBridge(
      () => frb_account_commands.syncAccountModels(
        operationId: operationId.value,
        accountId: identity.accountId,
      ),
    );
    return ModelSyncAdmission(
      operationId: OperationId(reply.operationId),
      account: NativeAccountIdentity(reply.accountId),
      queryGeneration: reply.queryGeneration.toInt(),
      joinedExisting: reply.joinedExisting,
    );
  }

  Future<AccountUsageFrame> queryAccountUsage(
    NativeAccountIdentity identity,
  ) async {
    await _ensureReady();
    final frame = _accountFrameFromFrb(
      await _callAccountsBridge(
        () => frb_account_commands.checkAccountUsage(
          accountId: identity.accountId,
        ),
      ),
    );
    if (frame is! AccountUsageFrame) {
      throw StateError('Usage query returned another domain');
    }
    return frame;
  }

  late final _accountCatalogCache = _SingleFlightCache<AccountCatalogView>(
    (catalog) => catalog.isUsable,
  );
  late final _acpCatalogCache = _SingleFlightCache<AcpAccountCatalogView>(
    (catalog) => catalog.isUsable,
  );

  Future<AccountCatalogView> loadAccountCatalog() =>
      _accountCatalogCache.getOrLoad(() async {
        await _ensureReady();
        return accountCatalogFromFrb(
          await _callAccountsBridge(frb.loadAccountCatalog),
        );
      });

  Future<AcpAccountCatalogView> loadAcpAccountCatalog() =>
      _acpCatalogCache.getOrLoad(() async {
        await _ensureReady();
        return _acpCatalogFromFrb(
          await _callAccountsBridge(frb.loadAcpAccountCatalog),
        );
      });

  Future<List<AcpModelReference>> readAcpModelReferences({
    required String accountId,
    required List<String> modelIds,
  }) async {
    await _ensureReady();
    final values = await _callAccountsBridge(
      () => frb_draft.studioAcpModelReferences(
        accountId: accountId,
        modelIds: modelIds,
      ),
    );
    AcpReferenceRate? rate(frb_draft.BridgeAcpReferenceRate? value) =>
        value == null
        ? null
        : AcpReferenceRate(value.input, value.output, value.source);
    return List.unmodifiable(
      values.map(
        (value) => AcpModelReference(
          modelId: value.modelId,
          quote: rate(value.quote),
          planner: rate(value.planner),
          executor: rate(value.executor),
        ),
      ),
    );
  }

  Future<AcpLocalDetectionCommandReply> startAcpLocalDetection({
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _acpLocalDetectionReplyFromFrb(
      await _callAccountsBridge(
        () => frb.startAcpLocalDetection(operationId: operationId.value),
      ),
    );
  }

  Future<AcpLocalDetectionCommandReply> cancelAcpLocalDetection({
    required OperationId operationId,
    required OperationId targetOperationId,
  }) async {
    await _ensureReady();
    return _acpLocalDetectionReplyFromFrb(
      await _callAccountsBridge(
        () => frb.cancelAcpLocalDetection(
          operationId: operationId.value,
          targetOperationId: targetOperationId.value,
        ),
      ),
    );
  }

  Future<SettingsCommandReply> saveAcpAccount(
    AcpAccountUpdateView account, {
    required OperationId operationId,
    required BigInt? expectedDocumentRevision,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb.saveAcpAccount(
          operationId: operationId.value,
          expectedDocumentRevision: expectedDocumentRevision,
          account: _acpAccountUpdateToFrb(account),
        ),
      ),
    );
  }

  Future<SettingsCommandReply> removeAcpAccount(
    String accountId, {
    required OperationId operationId,
    required BigInt expectedDocumentRevision,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb.removeAcpAccount(
          operationId: operationId.value,
          expectedDocumentRevision: expectedDocumentRevision,
          accountId: accountId,
        ),
      ),
    );
  }

  Future<AcpAuthCommandReply> startAcpAuth({
    required OperationId operationId,
    required String accountId,
    required int expectedConnectionRevision,
    required AcpAuthActionView action,
  }) async {
    await _ensureReady();
    return _acpAuthReplyFromFrb(
      await _callAccountsBridge(
        () => frb.startAcpAuth(
          operationId: operationId.value,
          accountId: accountId,
          expectedConnectionRevision: BigInt.from(expectedConnectionRevision),
          action: _acpAuthActionToFrb(action),
        ),
      ),
    );
  }

  Future<AcpAuthCommandReply> continueAcpAuth({
    required OperationId operationId,
    required String accountId,
    required int expectedConnectionRevision,
    required OperationId targetOperationId,
    required String methodId,
  }) async {
    await _ensureReady();
    return _acpAuthReplyFromFrb(
      await _callAccountsBridge(
        () => frb.continueAcpAuth(
          operationId: operationId.value,
          accountId: accountId,
          expectedConnectionRevision: BigInt.from(expectedConnectionRevision),
          targetOperationId: targetOperationId.value,
          methodId: methodId,
        ),
      ),
    );
  }

  Future<AcpAuthCommandReply> cancelAcpAuth({
    required OperationId operationId,
    required String accountId,
    required OperationId targetOperationId,
  }) async {
    await _ensureReady();
    return _acpAuthReplyFromFrb(
      await _callAccountsBridge(
        () => frb.cancelAcpAuth(
          operationId: operationId.value,
          accountId: accountId,
          targetOperationId: targetOperationId.value,
        ),
      ),
    );
  }

  Future<AcpInstallCommandReply> startAcpInstall({
    required OperationId operationId,
    required AcpProviderView provider,
  }) async {
    await _ensureReady();
    return _acpInstallReplyFromFrb(
      await _callAccountsBridge(
        () => frb.startAcpInstall(
          operationId: operationId.value,
          provider: _acpProviderToFrb(provider),
        ),
      ),
    );
  }

  Future<AcpInstallCommandReply> cancelAcpInstall({
    required OperationId operationId,
    required AcpProviderView provider,
    required OperationId targetOperationId,
  }) async {
    await _ensureReady();
    return _acpInstallReplyFromFrb(
      await _callAccountsBridge(
        () => frb.cancelAcpInstall(
          operationId: operationId.value,
          provider: _acpProviderToFrb(provider),
          targetOperationId: targetOperationId.value,
        ),
      ),
    );
  }

  Future<AcpInstallCommandReply> checkAcpInstallUpdate({
    required OperationId operationId,
    required AcpProviderView provider,
  }) async {
    await _ensureReady();
    return _acpInstallReplyFromFrb(
      await _callAccountsBridge(
        () => frb.checkAcpInstallUpdate(
          operationId: operationId.value,
          provider: _acpProviderToFrb(provider),
        ),
      ),
    );
  }

  Future<SettingsCommandReply> setSystemAgentEnabled({
    required OperationId operationId,
    required String profileId,
    required bool enabled,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb.setSystemAgentEnabled(
          operationId: operationId.value,
          profileId: profileId,
          enabled: enabled,
        ),
      ),
    );
  }

  Future<SettingsCommandReply> saveUserAgentProfile(
    AgentProfileDraft draft, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _callAccountsBridge(
        () => frb.saveUserAgentProfile(
          operationId: operationId.value,
          expectedDocumentRevision: draft.definition.revision.isEmpty
              ? null
              : draft.definition.revision,
          profileId: draft.id,
          enabled: draft.enabled,
          displayName: draft.definition.displayName,
          description: draft.definition.description,
          whenToUse: draft.definition.whenToUse,
          binding: agentBindingToFrb(draft.binding),
          workspaceMode: switch (draft.workspaceMode) {
            AgentWorkspaceMode.unrestricted =>
              frb.BridgeAgentWorkspaceMode.unrestricted,
            AgentWorkspaceMode.directory =>
              frb.BridgeAgentWorkspaceMode.directory,
            AgentWorkspaceMode.worktree =>
              frb.BridgeAgentWorkspaceMode.worktree,
            AgentWorkspaceMode.review => frb.BridgeAgentWorkspaceMode.review,
          },
        ),
      ),
    );
  }
}
