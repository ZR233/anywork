part of 'studio_api.dart';

/// Skills, Computer Use, MCP, LSP, and Bots transport adapters.
mixin _FrbIntegrationsTransport {
  Future<void> _ensureReady();
  Future<T> _callBridge<T>(Future<T> Function() action) =>
      FrbStudioTransport._bridgeCall(action);

  Future<SkillsStateSnapshot> readSkillsState(String workspaceId) async {
    await _ensureReady();
    return _skillsStateFromFrb(
      await _callBridge(() => frb.readSkillsState(workspaceId: workspaceId)),
    );
  }

  Future<SkillsStateSnapshot> discoverSkills(String workspaceId) async {
    await _ensureReady();
    return _skillsStateFromFrb(
      await _callBridge(() => frb.discoverSkills(workspaceId: workspaceId)),
    );
  }

  Future<SkillSearchResultView> searchSkills(
    String workspaceId,
    String query, {
    int limit = 50,
  }) async {
    await _ensureReady();
    return _skillSearchResultFromFrb(
      await _callBridge(
        () => frb.searchSkills(
          workspaceId: workspaceId,
          query: query,
          limit: limit,
        ),
      ),
    );
  }

  Future<ComputerUseDetection> detectComputerUse({
    String? command,
    required bool automatic,
  }) async {
    await _ensureReady();
    final value = await _callBridge(
      () => frb.detectComputerUse(command: command, automatic: automatic),
    );
    return switch (value) {
      frb.BridgeComputerUseDetection_Unsupported() =>
        const ComputerUseDetection(ComputerUseStatus.unsupported),
      frb.BridgeComputerUseDetection_NotFound() => const ComputerUseDetection(
        ComputerUseStatus.notFound,
      ),
      frb.BridgeComputerUseDetection_Disabled() => const ComputerUseDetection(
        ComputerUseStatus.disabled,
      ),
      frb.BridgeComputerUseDetection_Configured(
        :final command,
        :final version,
      ) =>
        ComputerUseDetection(
          ComputerUseStatus.configured,
          command: command,
          version: version,
        ),
    };
  }

  Future<McpDraft> mcpDocumentDraft(
    McpScope scope,
    String source, {
    McpForm? edit,
  }) async {
    await _ensureReady();
    final draft = await _callBridge(
      () => frb.mcpDocumentDraft(
        scope: _mcpScopeToFrb(scope),
        source: source,
        edit: edit == null
            ? null
            : frb.BridgeMcpForm(
                id: edit.id,
                kind: edit.kind,
                enabled: edit.enabled,
                required_: edit.required,
                transport: edit.transport,
                endpoint: edit.endpoint,
                args: edit.args,
                variables: edit.variables,
                cwd: edit.cwd,
                bearerTokenEnvVar: edit.bearerTokenEnvVar,
                startupMode: edit.startupMode,
                startupTimeout: edit.startupTimeout,
                toolTimeout: edit.toolTimeout,
                enabledTools: edit.enabledTools,
                disabledTools: edit.disabledTools,
              ),
      ),
    );
    final form = draft.form;
    return McpDraft(
      source: draft.source,
      form: McpForm(
        id: form.id,
        kind: form.kind,
        enabled: form.enabled,
        required: form.required_,
        transport: form.transport,
        endpoint: form.endpoint,
        args: form.args,
        variables: form.variables,
        cwd: form.cwd,
        bearerTokenEnvVar: form.bearerTokenEnvVar,
        startupMode: form.startupMode,
        startupTimeout: form.startupTimeout,
        toolTimeout: form.toolTimeout,
        enabledTools: form.enabledTools,
        disabledTools: form.disabledTools,
      ),
    );
  }

  Future<McpCatalogSnapshot> readMcpCatalog(McpScope scope) async {
    await _ensureReady();
    return _mcpCatalogFromFrb(
      await _callBridge(() => frb.readMcpCatalog(scope: _mcpScopeToFrb(scope))),
    );
  }

  Future<McpCatalogSnapshot> reloadMcpCatalog(McpScope scope) async {
    await _ensureReady();
    return _mcpCatalogFromFrb(
      await _callBridge(
        () => frb.reloadMcpCatalog(scope: _mcpScopeToFrb(scope)),
      ),
    );
  }

  Future<McpDocumentContent> readMcpDocument(McpDocumentRef document) async {
    await _ensureReady();
    return _mcpDocumentContentFromFrb(
      await _callBridge(
        () => frb.readMcpDocument(document: _mcpDocumentRefToFrb(document)),
      ),
    );
  }

  Future<McpDocumentCommitReceipt> createMcpDocument({
    required McpScope scope,
    required String id,
    required String rawToml,
  }) async {
    await _ensureReady();
    return _mcpDocumentCommitReceiptFromFrb(
      await _callBridge(
        () => frb.createMcpDocument(
          input: frb.BridgeCreateMcpDocumentInput(
            scope: _mcpScopeToFrb(scope),
            id: id,
            rawToml: rawToml,
          ),
        ),
      ),
    );
  }

  Future<McpDocumentCommitReceipt> updateMcpDocument({
    required McpDocumentRef document,
    required int expectedRevision,
    required String rawToml,
  }) async {
    await _ensureReady();
    return _mcpDocumentCommitReceiptFromFrb(
      await _callBridge(
        () => frb.updateMcpDocument(
          input: frb.BridgeUpdateMcpDocumentInput(
            document: _mcpDocumentRefToFrb(document),
            expectedRevision: BigInt.from(expectedRevision),
            rawToml: rawToml,
          ),
        ),
      ),
    );
  }

  Future<McpDocumentCommitReceipt> deleteMcpDocument({
    required McpDocumentRef document,
    required int expectedRevision,
  }) async {
    await _ensureReady();
    return _mcpDocumentCommitReceiptFromFrb(
      await _callBridge(
        () => frb.deleteMcpDocument(
          input: frb.BridgeDeleteMcpDocumentInput(
            document: _mcpDocumentRefToFrb(document),
            expectedRevision: BigInt.from(expectedRevision),
          ),
        ),
      ),
    );
  }

  Future<ThreadMcpStateSnapshot> reconnectThreadMcp({
    required String threadId,
    String? serverId,
  }) async {
    await _ensureReady();
    return _threadMcpStateFromFrb(
      await _callBridge(
        () => frb.reconnectThreadMcp(
          input: frb.BridgeReconnectThreadMcpInput(
            threadId: threadId,
            serverId: serverId,
          ),
        ),
      ),
    );
  }

  Future<ThreadLspStateSnapshot> readThreadLspState(String threadId) async {
    await _ensureReady();
    return _threadLspStateFromFrb(
      await _callBridge(() => frb.readThreadLspState(threadId: threadId)),
    );
  }

  Future<ThreadLspStateSnapshot> resetThreadLspServer({
    required String threadId,
    required String bindingId,
    required String serverId,
  }) async {
    await _ensureReady();
    return _threadLspStateFromFrb(
      await _callBridge(
        () => frb.resetThreadLspServer(
          input: frb_thread_lsp_types.ThreadLspResetInput(
            threadId: threadId,
            bindingId: bindingId,
            serverId: serverId,
          ),
        ),
      ),
    );
  }

  Future<LspStateSnapshot> readLspState() async {
    await _ensureReady();
    return _lspStateFromFrb(await _callBridge(frb.readLspState));
  }

  Future<void> probeLspServer(String workspaceId) async {
    await _ensureReady();
    await _callBridge(() => frb.probeLspServer(workspaceId: workspaceId));
  }

  Future<void> resetLspServer(
    LspProjectResetTarget target,
    String serverId,
  ) async {
    await _ensureReady();
    await _callBridge(
      () => frb.resetLsp(
        input: frb.LspScopeInput.server(
          target: _projectLspResetTarget(target),
          serverId: serverId,
        ),
      ),
    );
  }

  Future<void> resetLspWorkspace(LspProjectResetTarget target) async {
    await _ensureReady();
    await _callBridge(
      () => frb.resetLsp(
        input: frb.LspScopeInput.workspace(
          target: _projectLspResetTarget(target),
        ),
      ),
    );
  }

  frb.LspProjectResetTargetInput _projectLspResetTarget(
    LspProjectResetTarget target,
  ) => frb.LspProjectResetTargetInput(
    workspaceId: target.workspaceId,
    executorId: target.executorId,
    workspaceRoot: target.workspaceRoot,
  );

  Future<BotsCommandReply> saveBot(SaveBotRequest request) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.saveBot(request: _saveBotToFrb(request)),
      ),
    );
  }

  Future<BotsCommandReply> startBotRegistration(
    StartBotRegistrationRequest request,
  ) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.startBotRegistration(
          request: frb_bots_types.BridgeStartBotRegistrationRequest(
            operationId: request.operationId,
            name: request.name,
            workspaceId: request.workspaceId,
          ),
        ),
      ),
    );
  }

  Future<BotsCommandReply> cancelBotRegistration(
    CancelBotRegistrationRequest request,
  ) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.cancelBotRegistration(
          request: frb_bots_types.BridgeCancelBotRegistrationRequest(
            operationId: request.operationId,
            attemptId: request.attemptId,
          ),
        ),
      ),
    );
  }

  Future<BotsCommandReply> setBotEnabled(SetBotEnabledRequest request) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.setBotEnabled(
          request: frb_bots_types.BridgeSetBotEnabledRequest(
            operationId: request.operationId,
            botId: request.botId,
            expectedConfigRevision: BigInt.from(request.expectedConfigRevision),
            enabled: request.enabled,
          ),
        ),
      ),
    );
  }

  Future<BotsCommandReply> deleteBot(DeleteBotRequest request) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.deleteBot(
          request: frb_bots_types.BridgeDeleteBotRequest(
            operationId: request.operationId,
            botId: request.botId,
            expectedConfigRevision: BigInt.from(request.expectedConfigRevision),
          ),
        ),
      ),
    );
  }

  Future<BotsCommandReply> retryBotConnection(
    RetryBotConnectionRequest request,
  ) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.retryBotConnection(
          request: frb_bots_types.BridgeRetryBotConnectionRequest(
            operationId: request.operationId,
            botId: request.botId,
          ),
        ),
      ),
    );
  }

  Future<BotsCommandReply> setBotTrustedUser(
    SetBotTrustedUserRequest request,
  ) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.setBotTrustedUser(
          request: frb_bots_types.BridgeSetBotTrustedUserRequest(
            operationId: request.operationId,
            botId: request.botId,
            expectedConfigRevision: BigInt.from(request.expectedConfigRevision),
            openId: request.openId,
            trusted: request.trusted,
          ),
        ),
      ),
    );
  }

  Future<BotsCommandReply> setBotTrustedChat(
    SetBotTrustedChatRequest request,
  ) async {
    await _ensureReady();
    return _botsCommandReplyFromFrb(
      await _callBridge(
        () => frb_bots.setBotTrustedChat(
          request: frb_bots_types.BridgeSetBotTrustedChatRequest(
            operationId: request.operationId,
            botId: request.botId,
            expectedConfigRevision: BigInt.from(request.expectedConfigRevision),
            chatId: request.chatId,
            trusted: request.trusted,
          ),
        ),
      ),
    );
  }

  Future<BotConversationPage> listBotConversations(
    ListBotConversationsRequest request,
  ) async {
    await _ensureReady();
    return _conversationPageFromFrb(
      await _callBridge(
        () => frb_bots.listBotConversations(
          request: frb_bots_types.BridgeListBotConversationsRequest(
            botId: request.botId,
            cursor: request.cursor,
            limit: request.limit,
          ),
        ),
      ),
    );
  }

  Future<BotMessagePage> readBotMessages(ReadBotMessagesRequest request) async {
    await _ensureReady();
    return _messagePageFromFrb(
      await _callBridge(
        () => frb_bots.readBotMessages(
          request: frb_bots_types.BridgeReadBotMessagesRequest(
            botId: request.botId,
            chatId: request.chatId,
            startTime: request.startTime,
            endTime: request.endTime,
            cursor: request.cursor,
            limit: request.limit,
          ),
        ),
      ),
    );
  }

  Future<BotSendResult> sendBotMessage(SendBotMessageRequest request) async {
    await _ensureReady();
    return _sendResultFromFrb(
      await _callBridge(
        () => frb_bots.sendBotMessage(
          request: frb_bots_types.BridgeSendBotMessageRequest(
            operationId: request.operationId,
            botId: request.botId,
            chatId: request.chatId,
            text: request.text,
          ),
        ),
      ),
    );
  }
}
