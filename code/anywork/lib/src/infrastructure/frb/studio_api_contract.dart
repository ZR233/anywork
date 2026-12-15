part of 'studio_api.dart';

/// Adapts native ports with independently injected content and progress owners.
class FrbStudioTransport
    with _FrbSessionDraftTransport, _FrbIntegrationsTransport
    implements
        StudioTransport,
        AccountFeedPort,
        AccountConfigurationPort,
        AccountModelsPort,
        AccountUsagePort,
        AcpPort,
        CostLedgerPort,
        ObservationTransport {
  FrbStudioTransport({
    required this.runtime,
    required this.contentScope,
    required this.progressScope,
  });

  final FrbRuntimeOwner runtime;
  final ClientScope contentScope;
  final ClientScope progressScope;

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    await _ensureReady();
    return _openFrbObservation(request, resourceId);
  }

  @override
  Future<CostLedgerProjection> readCostLedger(CostLedgerQuery query) async {
    await _ensureReady();
    final projection = await _bridgeCall(
      () => frb.queryUsageCosts(
        scope: switch (query.sessionId) {
          final id? => frb.BridgeCostScope.session(sessionId: id),
          null => const frb.BridgeCostScope.global(),
        },
        timeRange: query.startUtc == null
            ? null
            : frb.BridgeCostTimeRange(
                startUtc: PlatformInt64Util.from(query.startUtc!),
                endUtc: PlatformInt64Util.from(query.endUtc!),
              ),
        groupBy: frb.BridgeCostGroupBy.values.byName(query.groupBy.name),
      ),
    );
    return (
      revision: projection.revision,
      costs: costSummaryFromFrb(projection.costs),
      health: healthFromFrb(projection.health),
      groups: [
        for (final group in projection.groups)
          (
            id: switch (group.key) {
              frb.BridgeCostGroupKey_Agent(:final agent) =>
                '${agent.sessionId} / ${agent.agentId}',
              frb.BridgeCostGroupKey_Account(:final accountId) => accountId,
              frb.BridgeCostGroupKey_Model(:final modelId) => modelId,
              frb.BridgeCostGroupKey_Purpose(:final purpose) => purpose,
              frb.BridgeCostGroupKey_Day() ||
              frb.BridgeCostGroupKey_Unattributed() => null,
            },
            utcDay: switch (group.key) {
              frb.BridgeCostGroupKey_Day(:final utcDay) => utcDay.toInt(),
              _ => null,
            },
            agent: switch (group.key) {
              frb.BridgeCostGroupKey_Agent(:final agent) => agentKeyFromFrb(
                agent,
              ),
              _ => null,
            },
            costs: costSummaryFromFrb(group.costs),
          ),
      ],
    );
  }

  @override
  Future<void> retryRecovery() async {
    await _ensureReady();
    await _bridgeCall(frb.retryRecovery);
  }

  Future<ClientAcquisition<_FrbRawPull<H, T>>> _openPullObservation<H, F, T>({
    required String scopeName,
    required ClientResourceId resourceId,
    required Future<H> Function() open,
    required Future<F?> Function(H handle) next,
    required T Function(F frame) mapFrame,
    required void Function(H handle) requestClose,
    required Future<void> Function(H handle) close,
    required void Function(H handle) dispose,
  }) async {
    final entry = contentScope.open<_FrbRawPull<H, T>>(scopeName, (
      operation,
    ) async {
      await _ensureReady();
      final handle = await _bridgeCall(open);
      return _FrbRawPull(
        operation.resourceId,
        handle,
        (handle) async {
          final frame = await next(handle);
          return frame == null ? null : mapFrame(frame);
        },
        requestClose,
        close,
        dispose,
      );
    }, identity: resourceId);
    await entry.ready;
    return entry;
  }

  @override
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

  @override
  Future<AccountDomainFrame> readAccountDomain(
    AccountObservationTarget target,
  ) async {
    await _ensureReady();
    return _accountFrameFromFrb(
      await _bridgeCall(
        () => frb_account_feed.readAccountDomain(
          target: _accountTargetToFrb(target),
        ),
      ),
    );
  }

  @override
  Future<ChatGptLoginCommandReply> startChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
  }) async {
    await _ensureReady();
    return _chatGptLoginCommandReplyFromFrb(
      await _bridgeCall(
        () => frb_account_chatgpt.startChatgptLogin(
          loginId: loginId,
          editorId: editorId,
          accountId: accountId,
        ),
      ),
    );
  }

  @override
  Future<ChatGptLoginCommandReply> cancelChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
  }) async {
    await _ensureReady();
    return _chatGptLoginCommandReplyFromFrb(
      await _bridgeCall(
        () => frb_account_chatgpt.cancelChatgptLogin(
          loginId: loginId,
          editorId: editorId,
          accountId: accountId,
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> patchAccount(
    int revision,
    PatchAccountCommand command, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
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
            remoteCompactionPolicy: command.remoteCompactionPolicy == null
                ? null
                : _remoteCompactionPolicyToFrb(command.remoteCompactionPolicy!),
          ),
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> setAccountModelAutoCompact(
    int revision,
    AccountModelIdentity identity,
    AutoCompactIntent intent, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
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

  @override
  Future<SettingsCommandReply> setAccountModelConnection(
    int revision,
    AccountModelIdentity identity,
    ModelConnectionIntent intent, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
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

  @override
  Future<ModelSyncAdmission> syncAccountModels(
    NativeAccountIdentity identity, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final reply = await _bridgeCall(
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

  @override
  Future<AccountUsageFrame> queryAccountUsage(
    NativeAccountIdentity identity,
  ) async {
    await _ensureReady();
    final frame = _accountFrameFromFrb(
      await _bridgeCall(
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

  @override
  Future<void> _ensureReady() async {
    await runtime.ensureReady();
    if (runtime._closing) throw const ClientResourceClosed();
  }

  @override
  void sealForShutdown() => runtime.sealForShutdown();

  @override
  void revokeSafeDispose() => runtime.revokeSafeDispose();

  /// Closes content and startup concurrently using the caller's shared budget.
  ///
  /// Progress remains open for its independent shutdown phase.
  @override
  Future<DartResourceCloseResult> cancelDartSubscriptions({
    required ClientCloseBudget budget,
  }) async {
    final reports = await Future.wait([
      contentScope.close(budget: budget),
      runtime.startupScope.close(budget: budget),
    ]);
    return DartResourceCloseResult(
      resources: CloseReport(
        unresolved: [for (final report in reports) ...report.unresolved],
      ),
    );
  }

  /// Joins the independent progress owner without closing content or the root.
  @override
  Future<DartResourceCloseResult> closeShutdownProgress({
    required ClientCloseBudget budget,
  }) async => DartResourceCloseResult(
    resources: await progressScope.close(budget: budget),
  );

  @override
  StudioShutdownIssue? recordedBeginExitIssue(Object error) {
    final issue = runtime._beginExitIssue;
    return issue != null && identical(error, runtime._beginExitFailure)
        ? issue
        : null;
  }

  @override
  Future<void> finishShutdownDiagnostics() =>
      runtime.finishShutdownDiagnostics();

  @override
  Future<AccountCatalogView> loadAccountCatalog() =>
      _accountCatalogCache.getOrLoad(() async {
        await _ensureReady();
        return accountCatalogFromFrb(await _bridgeCall(frb.loadAccountCatalog));
      });

  @override
  Future<AcpAccountCatalogView> loadAcpAccountCatalog() =>
      _acpCatalogCache.getOrLoad(() async {
        await _ensureReady();
        return _acpCatalogFromFrb(await _bridgeCall(frb.loadAcpAccountCatalog));
      });

  @override
  Future<AcpLocalDetectionCommandReply> startAcpLocalDetection({
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _acpLocalDetectionReplyFromFrb(
      await _bridgeCall(
        () => frb.startAcpLocalDetection(operationId: operationId.value),
      ),
    );
  }

  @override
  Future<AcpLocalDetectionCommandReply> cancelAcpLocalDetection({
    required OperationId operationId,
    required OperationId targetOperationId,
  }) async {
    await _ensureReady();
    return _acpLocalDetectionReplyFromFrb(
      await _bridgeCall(
        () => frb.cancelAcpLocalDetection(
          operationId: operationId.value,
          targetOperationId: targetOperationId.value,
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> saveAcpAccount(
    AcpAccountUpdateView account, {
    required OperationId operationId,
    required BigInt? expectedDocumentRevision,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.saveAcpAccount(
          operationId: operationId.value,
          expectedDocumentRevision: expectedDocumentRevision,
          account: _acpAccountUpdateToFrb(account),
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> removeAcpAccount(
    String accountId, {
    required OperationId operationId,
    required BigInt expectedDocumentRevision,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.removeAcpAccount(
          operationId: operationId.value,
          expectedDocumentRevision: expectedDocumentRevision,
          accountId: accountId,
        ),
      ),
    );
  }

  @override
  Future<AcpAuthCommandReply> startAcpAuth({
    required OperationId operationId,
    required String accountId,
    required int expectedConnectionRevision,
    required AcpAuthActionView action,
  }) async {
    await _ensureReady();
    return _acpAuthReplyFromFrb(
      await _bridgeCall(
        () => frb.startAcpAuth(
          operationId: operationId.value,
          accountId: accountId,
          expectedConnectionRevision: BigInt.from(expectedConnectionRevision),
          action: _acpAuthActionToFrb(action),
        ),
      ),
    );
  }

  @override
  Future<AcpAuthCommandReply> continueAcpAuth({
    required OperationId operationId,
    required String accountId,
    required int expectedConnectionRevision,
    required OperationId targetOperationId,
    required String methodId,
  }) async {
    await _ensureReady();
    return _acpAuthReplyFromFrb(
      await _bridgeCall(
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

  @override
  Future<AcpAuthCommandReply> cancelAcpAuth({
    required OperationId operationId,
    required String accountId,
    required OperationId targetOperationId,
  }) async {
    await _ensureReady();
    return _acpAuthReplyFromFrb(
      await _bridgeCall(
        () => frb.cancelAcpAuth(
          operationId: operationId.value,
          accountId: accountId,
          targetOperationId: targetOperationId.value,
        ),
      ),
    );
  }

  @override
  Future<AcpInstallCommandReply> startAcpInstall({
    required OperationId operationId,
    required AcpProviderView provider,
  }) async {
    await _ensureReady();
    return _acpInstallReplyFromFrb(
      await _bridgeCall(
        () => frb.startAcpInstall(
          operationId: operationId.value,
          provider: _acpProviderToFrb(provider),
        ),
      ),
    );
  }

  @override
  Future<AcpInstallCommandReply> cancelAcpInstall({
    required OperationId operationId,
    required AcpProviderView provider,
    required OperationId targetOperationId,
  }) async {
    await _ensureReady();
    return _acpInstallReplyFromFrb(
      await _bridgeCall(
        () => frb.cancelAcpInstall(
          operationId: operationId.value,
          provider: _acpProviderToFrb(provider),
          targetOperationId: targetOperationId.value,
        ),
      ),
    );
  }

  @override
  Future<AcpInstallCommandReply> checkAcpInstallUpdate({
    required OperationId operationId,
    required AcpProviderView provider,
  }) async {
    await _ensureReady();
    return _acpInstallReplyFromFrb(
      await _bridgeCall(
        () => frb.checkAcpInstallUpdate(
          operationId: operationId.value,
          provider: _acpProviderToFrb(provider),
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> setSystemAgentEnabled({
    required OperationId operationId,
    required String profileId,
    required bool enabled,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.setSystemAgentEnabled(
          operationId: operationId.value,
          profileId: profileId,
          enabled: enabled,
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> saveUserAgentProfile(
    AgentProfileDraft draft, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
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

  @override
  Future<void> cleanupPreservedWorktree({
    required String ownerKind,
    required String ownerThreadId,
    required int expectedLeaseRevision,
  }) async {
    await _ensureReady();
    await _bridgeCall(
      () => frb.cleanupPreservedWorktree(
        ownerKind: ownerKind,
        ownerThreadId: ownerThreadId,
        expectedLeaseRevision: BigInt.from(expectedLeaseRevision),
      ),
    );
  }

  @override
  Future<StudioBootstrap> readBootstrap() async {
    await _ensureReady();
    final watch = Stopwatch()..start();
    final state = studioBootstrapFromFrbSnapshot(
      await _bridgeCall(frb.readStudioState),
    );
    debugPrint(
      'startup_stage=read_state elapsed_ms=${watch.elapsedMilliseconds}',
    );
    return state;
  }

  @override
  Future<ThreadsObservationHandle> openThreadsObservation(
    DirectoryQuery query,
    DirectoryWindow window, {
    required ClientResourceId resourceId,
  }) async {
    final entry = await _openPullObservation(
      scopeName: 'thread-directory',
      resourceId: resourceId,
      open: () => frb_directory_feed.openThreadsObservation(
        query: frb_directory_types.BridgeThreadDirectoryQuery(
          workspaceId: query.workspaceId,
          search: query.search,
          archived: query.archived,
          filter: switch (query.filter) {
            DirectoryFilter.all =>
              frb_directory_types.BridgeThreadDirectoryFilter.all,
            DirectoryFilter.running =>
              frb_directory_types.BridgeThreadDirectoryFilter.running,
            DirectoryFilter.attention =>
              frb_directory_types.BridgeThreadDirectoryFilter.attention,
          },
          threadIds: query.threadIds,
          excludedThreadIds: query.excludedThreadIds,
          groupByWorkspace: query.groupByWorkspace,
          pinnedWorkspaceIds: query.pinnedWorkspaceIds,
        ),
        window: frb_directory_types.BridgeThreadDirectoryWindow(
          before: window.before,
          limit: window.limit,
        ),
      ),
      next: (handle) => handle.next(),
      mapFrame: _threadDirectoryFrameFromFrb,
      requestClose: (handle) => handle.requestClose(),
      close: (handle) => handle.close(),
      dispose: (handle) => handle.dispose(),
    );
    return _FrbThreadsObservation(entry, await entry.ready);
  }

  @override
  Future<ThreadObservationHandle> openThreadObservation(
    String threadId, {
    required ClientResourceId resourceId,
  }) async {
    final entry = await _openPullObservation(
      scopeName: 'thread-metadata',
      resourceId: resourceId,
      open: () => frb_directory_feed.openThreadObservation(threadId: threadId),
      next: (handle) => handle.next(),
      mapFrame: _threadMetadataFrameFromFrb,
      requestClose: (handle) => handle.requestClose(),
      close: (handle) => handle.close(),
      dispose: (handle) => handle.dispose(),
    );
    return _FrbThreadObservation(entry, await entry.ready);
  }

  @override
  Future<SessionDirectoryRow> restoreThread(String threadId) async {
    await _ensureReady();
    return _sessionDirectoryRowFromFrb(
      await _bridgeCall(() => frb.restoreThread(threadId: threadId)),
    );
  }

  @override
  Future<NativeAgentInfoSnapshot> readThreadAgentInfo(String threadId) async {
    await _ensureReady();
    final snapshot = await _bridgeCall(
      () => frb_agent_info.studioReadThreadAgentInfo(threadId: threadId),
    );
    return _nativeAgentInfoSnapshotFromFrb(snapshot);
  }

  @override
  Future<WorkflowRuntimeGraphSnapshotView?> getThreadWorkflowGraph(
    String threadId,
  ) async {
    await _ensureReady();
    final graph = await _bridgeCall(
      () => frb.getThreadWorkflowGraph(threadId: threadId),
    );
    return graph == null ? null : workflowGraphFromFrb(graph);
  }

  @override
  Future<StudioProject> renameProject(String workspaceId, String name) async {
    await _ensureReady();
    return _projectFromFrb(
      await _bridgeCall(
        () => frb.renameProject(workspaceId: workspaceId, name: name),
      ),
    );
  }

  @override
  Future<StudioProject> openProject(String path) async {
    await _ensureReady();
    return _projectFromFrb(
      await _bridgeCall(() => frb.openProject(path: path)),
    );
  }

  @override
  Future<ProjectDirectoryState> prepareStandaloneWorkspace() async {
    await _ensureReady();
    return _projectDirectoryFromFrb(
      await _bridgeCall(frb.prepareStandaloneWorkspace),
    );
  }

  @override
  Future<List<SshServer>> listSshServers() async {
    await _ensureReady();
    final servers = await _bridgeCall(frb_ssh.listSshServers);
    return servers.map(_sshServerFromFrb).toList(growable: false);
  }

  @override
  Future<SshServer> saveSshServer(SaveSshServerCommand command) async {
    await _ensureReady();
    final server = await _bridgeCall(
      () => frb_ssh.saveSshServer(
        request: frb_ssh_types.SaveSshServerRequest(
          alias: command.alias,
          hostName: command.hostName,
          port: command.port,
          username: command.username,
          identityFile: command.identityFile,
          password: switch (command.password.action) {
            SshPasswordAction.preserve =>
              const frb_ssh_types.SshPasswordInput.preserve(),
            SshPasswordAction.replace => frb_ssh_types.SshPasswordInput.replace(
              value: command.password.value!,
            ),
            SshPasswordAction.clear =>
              const frb_ssh_types.SshPasswordInput.clear(),
          },
        ),
      ),
    );
    return _sshServerFromFrb(server);
  }

  @override
  Future<void> deleteSshServer(String alias) async {
    await _ensureReady();
    await _bridgeCall(() => frb_ssh.deleteSshServer(alias: alias));
  }

  @override
  Future<SshConnectionView> authenticateSshServer(
    AuthenticateSshServerCommand command,
  ) async {
    await _ensureReady();
    final snapshot = await _bridgeCall(
      () => frb_ssh.authenticateSshServer(
        request: frb_ssh_types.AuthenticateSshServerRequest(
          alias: command.alias,
          password: command.password,
          rememberPassword: command.rememberPassword,
        ),
      ),
    );
    return _sshConnectionFromFrb(snapshot);
  }

  @override
  Future<SshConnectionView> testSshConnection(String alias) async {
    await _ensureReady();
    return _sshConnectionFromFrb(
      await _bridgeCall(() => frb_ssh.testSshConnection(alias: alias)),
    );
  }

  @override
  Future<SshConnectionView> reconnectSshServer(String alias) async {
    await _ensureReady();
    return _sshConnectionFromFrb(
      await _bridgeCall(() => frb_ssh.reconnectSshServer(alias: alias)),
    );
  }

  @override
  Future<RemoteDirectoryListing> browseRemoteDirectories(
    String alias, {
    String? path,
    String? cursor,
  }) async {
    await _ensureReady();
    final listing = await _bridgeCall(
      () => frb_ssh.browseRemoteDirectories(
        alias: alias,
        path: path,
        cursor: cursor,
      ),
    );
    return RemoteDirectoryListing(
      path: listing.path,
      parent: listing.parent,
      nextCursor: listing.nextCursor,
      entries: listing.entries
          .map(
            (entry) => RemoteDirectoryEntry(name: entry.name, path: entry.path),
          )
          .toList(growable: false),
    );
  }

  @override
  Future<void> closeRemoteDirectory(String alias, String cursor) async {
    await _ensureReady();
    await _bridgeCall(
      () => frb_ssh.closeRemoteDirectory(alias: alias, cursor: cursor),
    );
  }

  @override
  Future<StudioProject> openRemoteProject(String alias, String path) async {
    await _ensureReady();
    return _projectFromFrb(
      await _bridgeCall(
        () => frb_ssh.openRemoteProject(alias: alias, path: path),
      ),
    );
  }

  @override
  Future<void> activateProject(String workspaceId) async {
    await _ensureReady();
    await _bridgeCall(() => frb.activateProject(workspaceId: workspaceId));
  }

  @override
  Stream<NewThreadStartEvent> startNewThread(
    String workspaceId,
    StudioPromptInput input,
    ThreadModeId mode, {
    required ModeModelRouteView route,
    String? serviceTier,
    required DelegationMode delegationMode,
    required DelegationPreference delegationPreference,
    String? workspaceMode,
  }) async* {
    await _ensureReady();
    try {
      await for (final event in frb.startNewThread(
        request: frb.BridgeStartNewThreadRequest(
          workspaceId: workspaceId,
          input: await _bridgePromptInput(input),
          mode: mode.id,
          accountId: route.accountId,
          modelId: route.modelId,
          effort: route.effort.isEmpty ? null : route.effort,
          serviceTier: serviceTier,
          workspaceMode: workspaceMode,
          delegationMode: _delegationModeToFrb(delegationMode),
          delegationPreference: _delegationPreferenceToFrb(
            delegationPreference,
          ),
        ),
      )) {
        yield _newThreadStartEventFromFrb(event);
      }
    } catch (error, stackTrace) {
      Error.throwWithStackTrace(_studioFailure(error), stackTrace);
    }
  }

  @override
  Future<RenameThreadCommandReply> renameThread(
    String threadId,
    String title, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.renameThread(
        operationId: operationId.value,
        threadId: threadId,
        title: title,
      ),
    );
    return RenameThreadCommandReply(
      thread: _sessionDirectoryRowFromFrb(response.thread),
      receipt: _commandReceiptFromFrb(response.receipt),
    );
  }

  @override
  Future<ArchiveThreadCommandReply> archiveThread(
    String threadId, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () =>
          frb.archiveThread(operationId: operationId.value, threadId: threadId),
    );
    return ArchiveThreadCommandReply(
      result: ArchiveThreadResult(
        archivedRootId: response.result.archivedRootId,
        removedThreadIds: response.result.removedThreadIds,
        nextRoot: response.result.nextRoot == null
            ? null
            : _sessionDirectoryRowFromFrb(response.result.nextRoot!),
      ),
      receipt: _commandReceiptFromFrb(response.receipt),
    );
  }

  @override
  Future<DeleteThreadCommandReply?> deleteThread(
    String threadId, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () =>
          frb.deleteThread(operationId: operationId.value, threadId: threadId),
    );
    if (response == null) return null;
    return DeleteThreadCommandReply(
      result: DeleteThreadResult(
        deletedRootId: response.result.deletedRootId,
        deletedThreadIds: response.result.deletedThreadIds,
        nextRoot: response.result.nextRoot == null
            ? null
            : _sessionDirectoryRowFromFrb(response.result.nextRoot!),
      ),
      receipt: _commandReceiptFromFrb(response.receipt),
    );
  }

  @override
  Future<void> archiveProject(String workspaceId) async {
    await _ensureReady();
    await _bridgeCall(() => frb.archiveProject(workspaceId: workspaceId));
  }

  @override
  Future<PersistenceStateSnapshot> retryPersistence() async {
    await _ensureReady();
    return _persistenceStateFromFrb(await _bridgeCall(frb.retryPersistence));
  }

  @override
  Future<PersistenceQueueSnapshot> retryThreadHistory(
    String threadId,
    int faultGeneration,
  ) async {
    await _ensureReady();
    return _persistenceQueueFromFrb(
      await _bridgeCall(
        () => frb.retryThreadHistory(
          threadId: threadId,
          faultGeneration: BigInt.from(faultGeneration),
        ),
      ),
    );
  }

  @override
  Future<PersistenceQueueSnapshot> resumeThreadHistory(
    String threadId,
    int faultGeneration,
  ) async {
    await _ensureReady();
    return _persistenceQueueFromFrb(
      await _bridgeCall(
        () => frb.resumeThreadHistory(
          threadId: threadId,
          faultGeneration: BigInt.from(faultGeneration),
        ),
      ),
    );
  }

  @override
  Future<ThreadModelRouteCommandReply> setThreadModelRoute({
    required OperationId operationId,
    required String threadId,
    required int expectedModelRouteRevision,
    required String accountId,
    required String modelId,
    String? effort,
    String? serviceTier,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.setThreadModelRoute(
        request: frb_command.BridgeSetThreadModelRouteRequest(
          operationId: operationId.value,
          threadId: threadId,
          expectedModelRouteRevision: BigInt.from(expectedModelRouteRevision),
          accountId: accountId,
          modelId: modelId,
          effort: effort,
          serviceTier: serviceTier,
        ),
      ),
    );
    return ThreadModelRouteCommandReply(
      receipt: _commandReceiptFromFrb(response.receipt),
      runtime: _threadRuntimeFromFrb(response.runtime),
      settings: _settingsStateFromFrb(response.settings),
      modeDefaultSaved: response.modeDefaultSaved,
      warning: response.warning,
    );
  }

  @override
  Future<void> compactThread(String threadId) async {
    await _ensureReady();
    await _bridgeCall(() => frb.compactThread(threadId: threadId));
  }

  @override
  Future<ThreadModeCommandReply> setThreadMode({
    required OperationId operationId,
    required String threadId,
    required ThreadModeId mode,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.setThreadMode(
        operationId: operationId.value,
        threadId: threadId,
        mode: mode.id,
      ),
    );
    return ThreadModeCommandReply(
      receipt: _commandReceiptFromFrb(response.receipt),
    );
  }

  @override
  Future<ModeDefinitionSnapshot> readThreadModeDefinition(String modeId) async {
    await _ensureReady();
    return _modeDefinitionSnapshotFromFrb(
      await _bridgeCall(
        () => frb_mode_editor.readThreadModeDefinition(modeId: modeId),
      ),
    );
  }

  @override
  Future<ModeDefinitionCommandReply> saveThreadModeDefinition(
    ModeDocument document, {
    required int expectedRevision,
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _modeDefinitionCommandReplyFromFrb(
      await _bridgeCall(
        () => frb_mode_editor.saveThreadModeDefinition(
          operationId: operationId.value,
          expectedRevision: BigInt.from(expectedRevision),
          document: _bridgeModeDocument(document),
        ),
      ),
    );
  }

  @override
  Future<ModeDefinitionCommandReply> deleteThreadModeDefinition(
    String modeId, {
    required int expectedRevision,
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _modeDefinitionCommandReplyFromFrb(
      await _bridgeCall(
        () => frb_mode_editor.deleteThreadModeDefinition(
          operationId: operationId.value,
          expectedRevision: BigInt.from(expectedRevision),
          modeId: modeId,
        ),
      ),
    );
  }

  @override
  Future<ModeDefinitionCommandReply> reloadThreadModeDefinitions({
    required int expectedRevision,
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _modeDefinitionCommandReplyFromFrb(
      await _bridgeCall(
        () => frb_mode_editor.reloadThreadModeDefinitions(
          operationId: operationId.value,
          expectedRevision: BigInt.from(expectedRevision),
        ),
      ),
    );
  }

  @override
  Future<ModeValidationResult> validateThreadModeDefinition(String json) async {
    await _ensureReady();
    return _modeValidationResultFromFrb(
      await _bridgeCall(
        () => frb_mode_editor.validateThreadModeDefinition(json: json),
      ),
    );
  }

  @override
  Future<String> threadModeDefinitionSchema() async {
    await _ensureReady();
    return _bridgeCall(frb_mode_editor.threadModeDefinitionSchema);
  }

  @override
  Future<WorkflowPreviewSnapshot> previewThreadModeWorkflow(
    WorkflowPreviewRequest request,
  ) async {
    await _ensureReady();
    return _workflowPreviewSnapshotFromFrb(
      await _bridgeCall(
        () => frb_mode_editor.previewThreadModeWorkflow(
          request: _bridgeWorkflowPreviewRequest(request),
        ),
      ),
    );
  }

  @override
  Stream<StudioShutdownProgress> subscribeShutdownProgress() {
    if (!runtime.runtimeOwnerPresent) return const Stream.empty();
    final entry = progressScope
        .open<_FrbRawEvent<frb.BridgeShutdownProgress, StudioShutdownProgress>>(
          'shutdown-progress',
          (operation) async {
            final handle = await _bridgeCall(
              frb_shutdown_sub.subscribeShutdownProgress,
            );
            return _FrbRawEvent(
              operation.resourceId,
              handle,
              (handle) => handle.shutdownStream(),
              (event) => switch (event) {
                frb.BridgeShutdownProgress_StoppingSubscriptions() =>
                  const StoppingSubscriptionsProgress(),
                frb.BridgeShutdownProgress_CancellingTurns() =>
                  const CancellingTurnsProgress(),
                frb.BridgeShutdownProgress_FlushingPersistence(
                  :final pendingCommits,
                ) =>
                  FlushingPersistenceProgress(
                    pendingCommits: pendingCommits.toInt(),
                  ),
                frb.BridgeShutdownProgress_StoppingAgents() =>
                  const StoppingAgentsProgress(),
                frb.BridgeShutdownProgress_StoppingMcp() =>
                  const StoppingMcpProgress(),
                frb.BridgeShutdownProgress_StoppingLsp() =>
                  const StoppingLspProgress(),
                frb.BridgeShutdownProgress_ClosingStores() =>
                  const ClosingStoresProgress(),
                frb.BridgeShutdownProgress_Stopped() => const StoppedProgress(),
              },
            );
          },
        );
    // Stream cancellation controls only its consumer; the independent progress
    // scope is closed and joined explicitly by the existing coordinator.
    return Stream.fromFuture(
      _publishRaw(entry, (raw) {
        raw.attach(onFailure: entry.requestClose);
        return raw.frames;
      }),
    ).asyncExpand((frames) => frames);
  }

  @override
  Future<StudioUpdateHandoff> beginRuntimeExit({
    required int remainingMs,
    StudioExitIntent intent = StudioExitIntent.exit,
    String? updateVersion,
  }) async {
    runtime.sealForShutdown();
    final outcome = await runtime._runBeginRuntimeExit(
      remainingMs,
      intent: switch (intent) {
        StudioExitIntent.exit => const frb_shutdown.BridgeExitIntent.exit(),
        StudioExitIntent.updateRestart =>
          frb_shutdown.BridgeExitIntent.updateRestart(
            version: updateVersion ?? '',
          ),
      },
    );
    final error = outcome.error;
    if (error != null) {
      // 原始错误/堆栈抛给协调器：协调器据 memoized issue（同一 correlation）作为 external
      // issue 继续收尾，绝不用无界等待或伪成功。
      Error.throwWithStackTrace(
        error,
        outcome.stackTrace ?? StackTrace.current,
      );
    }
    return observedUpdateHandoff;
  }

  @override
  StudioUpdateHandoff get observedUpdateHandoff =>
      runtime._observedUpdateHandoff;

  @override
  Future<StudioExitReport> shutdownRuntime({
    required int remainingMs,
    List<StudioShutdownIssue> externalIssues = const [],
    bool externalDartResourcesReported = false,
  }) {
    // The declaration never replaces the runtime's final root acknowledgement
    // and is not part of the native FRB wire.
    return runtime.shutdownAndDispose(
      remainingMs: remainingMs,
      externalIssues: externalIssues,
    );
  }

  @override
  Future<InteractionCommandReply> respondInteraction(
    String hostThreadId,
    String interactionId,
    int expectedRevision,
    InteractionResolutionCommand resolution, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.respondInteraction(
        operationId: operationId.value,
        hostThreadId: hostThreadId,
        expectedRevision: BigInt.from(expectedRevision),
        interactionId: interactionId,
        resolution: _interactionResolutionFromDomain(resolution),
      ),
    );
    return InteractionCommandReply(
      interaction: _interactionFromFrb(response.interaction),
      receipt: _commandReceiptFromFrb(response.receipt),
    );
  }

  static Future<T> _bridgeCall<T>(Future<T> Function() call) async {
    try {
      return await call();
    } catch (error, stackTrace) {
      Error.throwWithStackTrace(_studioFailure(error), stackTrace);
    }
  }

  @override
  Future<StopThreadCommandReply> stopThread(
    String threadId,
    String executionId, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.stopThread(
        operationId: operationId.value,
        threadId: threadId,
        expectedExecutionId: executionId,
      ),
    );
    return StopThreadCommandReply(
      threadId: response.threadId,
      executionId: response.executionId,
      stopped: response.stopped,
      receipt: _commandReceiptFromFrb(response.receipt),
    );
  }

  @override
  Future<ContinueThreadCommandReply> continueThread(
    String threadId,
    String continuationId, {
    required int expectedModelRouteRevision,
    required OperationId operationId,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.continueThread(
        operationId: operationId.value,
        threadId: threadId,
        expectedContinuationToken: continuationId,
        expectedModelRouteRevision: BigInt.from(expectedModelRouteRevision),
      ),
    );
    return ContinueThreadCommandReply(
      threadId: response.threadId,
      inputId: response.inputId,
      continuationId: response.continuationId,
      cursor: response.cursor.toInt(),
      receipt: _commandReceiptFromFrb(response.receipt),
    );
  }

  @override
  Future<ContinuationOperationView> readContinuationOperation(
    String threadId,
    String operationId,
    String expectedContinuationToken,
  ) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.readContinuationOperation(
        threadId: threadId,
        operationId: operationId,
        expectedContinuationToken: expectedContinuationToken,
      ),
    );
    return ContinuationOperationView(
      threadId: response.threadId,
      operationId: response.operationId,
      expectedContinuationToken: response.expectedContinuationToken,
      state:
          response.state == frb_command.BridgeContinuationOperationState.known
          ? ContinuationOperationState.known
          : ContinuationOperationState.notAccepted,
      acceptanceEpoch: response.acceptanceEpoch,
      executionId: response.executionId,
      turnId: response.turnId,
      acceptedRevision: response.acceptedRevision?.toInt(),
      disposition: response.disposition == null
          ? null
          : switch (response.disposition!) {
              frb_command.BridgeContinuationDisposition_Scheduled() =>
                ContinuationDisposition.scheduled,
              frb_command.BridgeContinuationDisposition_Effective() =>
                ContinuationDisposition.effective,
              frb_command.BridgeContinuationDisposition_NotExecuted() =>
                ContinuationDisposition.notExecuted,
            },
      notExecutedReason: switch (response.disposition) {
        frb_command.BridgeContinuationDisposition_NotExecuted(:final reason) =>
          reason,
        _ => null,
      },
      receipt: response.receipt == null
          ? null
          : _commandReceiptFromFrb(response.receipt!),
    );
  }

  @override
  Future<List<ChildInteractionSummary>> readChildInteractions(
    String threadId,
  ) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () => frb.readChildInteractions(threadId: threadId),
    );
    return response.map(_childInteractionFromFrb).toList();
  }

  @override
  Future<ConversationFeedHandle> openConversationFeed(
    String threadId, {
    int initialLimit = 50,
  }) {
    final entry = contentScope.open<_FrbRawConversationFeed>(
      'conversation-feed',
      (operation) async {
        await _ensureReady();
        final handle = await _bridgeCall(
          () => frb_timeline.openConversationFeed(
            threadId: threadId,
            initialLimit: initialLimit,
          ),
        );
        return _FrbRawConversationFeed(operation.resourceId, handle);
      },
    );
    return _publishRaw(entry, (raw) {
      raw.bind(entry);
      return FrbConversationFeedHandle._(entry, raw, _ensureReady);
    });
  }

  @override
  Future<SubmitPromptReceipt> submitPrompt(
    String threadId,
    StudioPromptInput input, {
    required int expectedModelRouteRevision,
  }) async {
    await _ensureReady();
    final response = await _bridgeCall(
      () async => frb.submitPrompt(
        threadId: threadId,
        input: await _bridgePromptInput(input),
        expectedModelRouteRevision: BigInt.from(expectedModelRouteRevision),
      ),
    );
    return SubmitPromptReceipt(
      threadId: response.threadId,
      inputId: response.inputId,
      cursor: response.revision.toInt(),
    );
  }

  @override
  Future<bool> cancelComposerOperation(String operationId) async {
    await _ensureReady();
    return _bridgeCall(
      () => frb_attachment.cancelComposerOperation(operationId: operationId),
    );
  }

  @override
  Future<AttachmentLocationView?> threadAttachmentLocation(
    String threadId,
    String attachmentId,
  ) async {
    await _ensureReady();
    final location = await _bridgeCall(
      () => frb_attachment.threadAttachmentLocation(
        threadId: threadId,
        attachmentId: attachmentId,
      ),
    );
    return location == null
        ? null
        : AttachmentLocationView(
            domain: AttachmentDomain.values[location.domain.index],
            displayPath: location.displayPath,
            localPath: location.localPath,
          );
  }

  @override
  Future<List<AttachmentRecordView>> listThreadAttachmentRecords(
    String threadId,
  ) async {
    await _ensureReady();
    final records = await _bridgeCall(
      () => frb_attachment.listThreadAttachmentRecords(threadId: threadId),
    );
    return [
      for (final record in records)
        AttachmentRecordView(
          id: record.id,
          filename: record.filename,
          mediaType: record.mediaType,
          modality: AttachmentModalityView.values[record.modality.index],
          byteSize: record.byteSize?.toInt(),
          width: record.width,
          height: record.height,
          storage: switch (record.storage) {
            frb_attachment_types.BridgeAttachmentStorage_Snapshot() =>
              const SnapshotAttachmentStorage(),
            frb_attachment_types.BridgeAttachmentStorage_Location(
              :final domain,
              :final hasPreview,
            ) =>
              LocationAttachmentStorage(
                AttachmentDomain.values[domain.index],
                hasPreview: hasPreview,
              ),
          },
        ),
    ];
  }

  @override
  Future<Uint8List> readThreadAttachment(
    String threadId,
    String attachmentId,
  ) async {
    await _ensureReady();
    return _bridgeCall(
      () => frb_attachment.readThreadAttachment(
        threadId: threadId,
        attachmentId: attachmentId,
      ),
    );
  }

  @override
  Future<String?> readAcpFileDisplay(String threadId, String displayId) async {
    await _ensureReady();
    return _bridgeCall(
      () => frb_attachment.readAcpFileDisplay(
        threadId: threadId,
        displayId: displayId,
      ),
    );
  }

  @override
  Future<SettingsCommandReply> saveRuntimePermissionMode(
    PermissionMode mode, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.saveRuntimePermissionMode(
          operationId: operationId.value,
          mode: _permissionModeLabel(mode),
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> createAccount(
    int expectedSettingsRevision,
    CreateAccountCommand command, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.createAccount(
          operationId: operationId.value,
          expectedSettingsRevision: BigInt.from(expectedSettingsRevision),
          input: frb.AccountSettingsInput(
            account: frb.AccountInput(
              accountId: command.identity.accountId,
              authentication: _accountAuthenticationIntentToFrb(
                command.authentication,
              ),
              remoteCompactionPolicy: _remoteCompactionPolicyToFrb(
                command.remoteCompactionPolicy,
              ),
              templateId: command.templateId,
              protocol: command.protocol,
              name: command.name,
              baseUrl: command.baseUrl,
              secret: _secretInput(command.secret),
              initialBillingPolicy: command.initialBillingPolicy == null
                  ? null
                  : billingPolicyToFrb(command.initialBillingPolicy!),
              customModels: command.customModels
                  .map(_manualModelInput)
                  .toList(),
              modelConnectionModes: [
                for (final connection in command.modelConnectionModes)
                  frb.AccountModelConnectionInput(
                    modelId: connection.modelId,
                    connectionMode: connection.connectionMode,
                  ),
              ],
              modelAutoCompactLimits: [
                for (final compact in command.modelAutoCompactLimits)
                  frb.AccountModelAutoCompactInput(
                    modelId: compact.modelId,
                    limit: BigInt.from(compact.limit),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> setDefaultAccount(
    int expectedSettingsRevision,
    String accountId, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.setDefaultAccount(
          operationId: operationId.value,
          expectedSettingsRevision: BigInt.from(expectedSettingsRevision),
          accountId: accountId,
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> removeAccountModel(
    int expectedSettingsRevision,
    String accountId,
    String modelId, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.removeAccountModel(
          operationId: operationId.value,
          expectedSettingsRevision: BigInt.from(expectedSettingsRevision),
          accountId: accountId,
          modelId: modelId,
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> setAccountModelEnabled(
    String accountId,
    String modelId,
    bool enabled, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.setAccountModelEnabled(
          operationId: operationId.value,
          accountId: accountId,
          modelId: modelId,
          enabled: enabled,
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> setAccountBillingPolicy(
    String accountId,
    BillingPolicy? billingPolicy, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.setAccountBillingPolicy(
          operationId: operationId.value,
          accountId: accountId,
          billingPolicy: billingPolicy == null
              ? null
              : billingPolicyToFrb(billingPolicy),
        ),
      ),
    );
  }

  @override
  Future<DelegationModelDetail> getDelegationModel(
    DelegationModelKey key,
  ) async {
    await _ensureReady();
    return delegationModelDetailFromFrb(
      await _bridgeCall(
        () => frb.getDelegationModel(
          request: frb.BridgeGetDelegationModelRequest(
            accountId: key.accountId,
            modelId: key.modelId,
          ),
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> removeAccount(
    int expectedSettingsRevision,
    String accountId, {
    required OperationId operationId,
    String? replacementAccountId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.removeAccount(
          operationId: operationId.value,
          expectedSettingsRevision: BigInt.from(expectedSettingsRevision),
          accountId: accountId,
          input: frb.RemoveAccountInput(
            replacementAccountId: replacementAccountId,
          ),
        ),
      ),
    );
  }

  @override
  Future<SettingsCommandReply> applySettingsField(
    SettingsFieldCommand command, {
    required OperationId operationId,
  }) async {
    await _ensureReady();
    return _settingsCommandReplyFromFrb(
      await _bridgeCall(
        () => frb.applySettingsField(
          operationId: operationId.value,
          input: _settingsFieldInputFromDomain(command),
        ),
      ),
    );
  }

  @override
  Future<SettingsStateSnapshot> readSettingsState() async {
    await _ensureReady();
    return _settingsStateFromFrb(await _bridgeCall(frb.readSettingsState));
  }
}
