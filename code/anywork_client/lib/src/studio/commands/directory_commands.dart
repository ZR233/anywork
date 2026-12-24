import '../../../models.dart';
import '../../../studio_ports.dart';
import '../../../anywork_client.dart' show ReadModel;
import '../anywork_client.dart';
import '../agent_directory_queries.dart';
import 'command_lane.dart';

class DirectoryCommands extends ReadModel<DirectoryCommandState> {
  DirectoryCommands(this._client) : super(const DirectoryCommandState());
  final AnyworkClient _client;
  final CommandLane _lane = CommandLane();
  final Set<String> _restoringThreads = {};
  int _standalonePreparationGeneration = 0;

  Future<void> close() {
    _lane.seal();
    return _lane.join();
  }

  /// 列出 Project 仓库的本地分支与当前检出点，供起始页选择工作树起点。
  Future<RepositoryBranchListing> listWorkspaceBranches(String workspaceId) {
    return _lane.run(() => _api.listWorkspaceBranches(workspaceId));
  }

  Future<void> openProject(String path) {
    return _navigate((intent) async {
      _throwIfAccessBlocked(workspaceId: null);
      final project = await _api.openProject(path);
      if (!_ownsNavigation(intent)) return;
      _throwIfAccessBlocked(workspaceId: project.id);
      if (_shouldActivateProject(project.id)) {
        await _api.activateProject(project.id);
      }
      if (!_ownsNavigation(intent)) return;
      await _selectProjectDefault(project.id, intent);
    });
  }

  /// Open a project for settings without activating it or navigating chat.
  /// The project-directory observation publishes the newly opened project.
  Future<StudioProject> registerProject(String path) => _lane.enqueue(() async {
    _throwIfAccessBlocked(workspaceId: null);
    final project = await _api.openProject(path);
    _throwIfAccessBlocked(workspaceId: project.id);
    return project;
  });

  /// SSH counterpart of [registerProject], including the existing name edit.
  Future<StudioProject> registerRemoteProject(
    String alias,
    String path, {
    String? name,
  }) => _lane.enqueue(() async {
    _throwIfAccessBlocked(workspaceId: null);
    final project = await _api.openRemoteProject(alias, path);
    _throwIfAccessBlocked(workspaceId: project.id);
    if (name != null && name != project.name) {
      return _api.renameProject(project.id, name);
    }
    return project;
  });

  /// 返回 true 仅当打开、激活并采用快照后，选中项目与请求身份一致。
  Future<bool> openRemoteProject(String alias, String path, {String? name}) {
    final intent = _client.selection.beginNavigation();
    _setStandalonePreparation(isPreparing: false, error: null);
    return _lane.enqueue(() async {
      if (!_ownsNavigation(intent)) return false;
      try {
        _throwIfAccessBlocked(workspaceId: null);
        var project = await _api.openRemoteProject(alias, path);
        if (!_ownsNavigation(intent)) return false;
        _throwIfAccessBlocked(workspaceId: project.id);
        if (name != null && name != project.name) {
          project = await _api.renameProject(project.id, name);
          if (!_ownsNavigation(intent)) return false;
        }
        if (_shouldActivateProject(project.id)) {
          await _api.activateProject(project.id);
        }
        if (!_ownsNavigation(intent)) return false;
        final selectedByIntent = await _selectProjectDefault(
          project.id,
          intent,
        );
        if (!selectedByIntent) return false;
        final selected = project;
        return selected.id == project.id &&
            selected.sshAlias == alias &&
            selected.path == project.path;
      } on StudioFailure {
        rethrow;
      } on Object {
        return false;
      }
    });
  }

  Future<void> selectProject(String workspaceId) {
    return _navigate((intent) async {
      _throwIfAccessBlocked(workspaceId: workspaceId);
      if (_client.selection.state.selectedProjectId == workspaceId) {
        return;
      }
      if (_shouldActivateProject(workspaceId)) {
        await _api.activateProject(workspaceId);
      }
      if (!_ownsNavigation(intent)) return;
      await _selectProjectDefault(workspaceId, intent);
    });
  }

  Future<void> selectThread(String threadId) {
    if (_client.threadCommands.isThreadRemovalPending(threadId)) {
      return Future<void>.error(StateError('Thread removal is pending'));
    }
    return _navigate((intent) async {
      final thread = await _requireThread(threadId);
      if (!_ownsNavigation(intent)) return;
      _throwIfRemovalPending(threadId, sessionId: thread.sessionId);
      _throwIfAccessBlocked(
        workspaceId: thread.workspaceId,
        threadId: threadId,
      );
      final selection = _client.selection.state;
      if (selection.selectedThreadId == threadId) {
        _client.selection.markOpened();
        return;
      }
      _client.selection.selectThread(
        workspaceId: thread.workspaceId,
        threadId: threadId,
      );
    });
  }

  Future<void> selectAgentThread(String threadId) {
    final sessionId = AgentDirectoryQueries.sessionId(
      threadId: threadId,
      agents: _client.project.state.agents?.values ?? const [],
    );
    if (_isRemovalPending(threadId, sessionId: sessionId)) {
      return Future<void>.error(StateError('Thread removal is pending'));
    }
    return _navigate((intent) => _selectAgentThread(threadId, intent));
  }

  Future<void> _selectAgentThread(String threadId, int intent) async {
    final selected = _client.selection.state;
    _throwIfAccessBlocked(
      workspaceId: selected.selectedProjectId,
      threadId: threadId,
    );
    final selectedId = selected.selectedThreadId;
    final selectedRow = selectedId == null
        ? null
        : await _readThread(selectedId);
    if (!_ownsNavigation(intent) ||
        !identical(_client.selection.state, selected)) {
      return;
    }
    final sessionId = AgentDirectoryQueries.sessionId(
      threadId: selectedId,
      agents: _client.project.state.agents?.values ?? const [],
      rows: [if (selectedRow != null) selectedRow],
    );
    if (sessionId == null ||
        !_sessionMembers(sessionId)
            .any((agent) => agent.threadId == threadId)) {
      return;
    }
    bool isCurrent() =>
        _ownsNavigation(intent) &&
        identical(_client.selection.state, selected) &&
        _sessionMembers(sessionId).any((agent) => agent.threadId == threadId);
    final target = await _requireThread(threadId);
    if (!isCurrent()) return;
    _throwIfRemovalPending(threadId, sessionId: target.sessionId);
    _throwIfAccessBlocked(
      workspaceId: selected.selectedProjectId,
      threadId: threadId,
    );
    if (target.sessionId != sessionId ||
        target.workspaceId != selected.selectedProjectId) {
      throw const StudioFailure(
        code: StudioFailureCode.protocol,
        message: 'Selected agent metadata did not match its canonical root',
        retryable: false,
        correlationId: 'client-select-agent',
      );
    }
    if (target.sessionId != sessionId ||
        target.workspaceId != selected.selectedProjectId)
      return;
    _throwIfAccessBlocked(workspaceId: target.workspaceId, threadId: threadId);
    _client.selection.selectThread(
      workspaceId: target.workspaceId,
      threadId: threadId,
    );
  }

  /// 启动恢复的待打开会话：清除 [SelectionStoreState.needsOpen]，让
  /// timeline/会话订阅按当前选择建流并请求首个历史窗口。
  ///
  /// recovery 阻塞访问时保持待打开状态，由用户解除阻塞后再次触发。
  Future<void> openSelectedThread() {
    final selectedId = _client.selection.state.selectedThreadId;
    if (selectedId != null &&
        _client.threadCommands.isThreadRemovalPending(selectedId)) {
      return Future<void>.error(StateError('Thread removal is pending'));
    }
    return _navigate((intent) async {
      final selection = _client.selection.state;
      final threadId = selection.selectedThreadId;
      if (threadId == null || !selection.needsOpen) return;
      _throwIfAccessBlocked(
        workspaceId: selection.selectedProjectId,
        threadId: threadId,
      );
      final thread = await _requireThread(threadId);
      if (!_ownsNavigation(intent)) return;
      _throwIfRemovalPending(threadId, sessionId: thread.sessionId);
      _client.selection.markOpened();
    });
  }

  /// A project-scoped new-session action is one navigation intent. Do not
  /// compose selectProject().then(beginNewThread), which can revive old intent.
  Future<void> beginNewThread({String? workspaceId}) {
    return _navigate((intent) async {
      final target = workspaceId ?? _client.selection.state.selectedProjectId;
      if (target == null) return;
      _throwIfAccessBlocked(workspaceId: target);
      if (_client.selection.state.selectedProjectId != target) {
        if (_shouldActivateProject(target)) {
          await _api.activateProject(target);
          if (!_ownsNavigation(intent)) return;
        }
      }
      _client.selection.selectProject(target);
    });
  }

  /// Prepare the canonical standalone owner and select it as a new-thread
  /// target. This never creates a Thread; submission remains owned by drafts.
  Future<void> beginStandaloneThread() {
    final preparation = ++_standalonePreparationGeneration;
    return _navigate(
      (intent) async {
        try {
          _throwIfAccessBlocked(workspaceId: null);
          final directory = await _api.prepareStandaloneWorkspace();
          if (_client.project.applyProjectDirectory(directory)) {
            _client.reconcileSelectedProject();
          }
          if (!_ownsNavigation(intent)) return;
          final standaloneProjects =
              (_client.project.state.projects?.values ??
                      const <StudioProject>[])
                  .where((project) => project.isStandalone)
                  .toList(growable: false);
          if (standaloneProjects.length != 1) {
            throw const StudioFailure(
              code: StudioFailureCode.protocol,
              message: 'Project directory must contain exactly one standalone workspace',
              retryable: false,
              correlationId: 'client-standalone-workspace',
            );
          }
          final project = standaloneProjects.single;
          _throwIfAccessBlocked(workspaceId: project.id);
          if (_shouldActivateProject(project.id)) {
            await _api.activateProject(project.id);
          }
          if (!_ownsNavigation(intent)) return;
          _setStandalonePreparation(isPreparing: false, error: null);
          _client.selection.selectProject(project.id);
        } catch (error) {
          if (_ownsNavigation(intent)) {
            _setStandalonePreparation(
              isPreparing: false,
              error: error.toString(),
            );
          }
          rethrow;
        }
      },
      standalonePreparation: true,
      preparationGeneration: preparation,
    );
  }

  bool isThreadRestorePending(String threadId) =>
      _restoringThreads.contains(threadId);

  Future<void> restoreThread(String threadId) async {
    _throwIfRemovalPending(threadId);
    if (!_restoringThreads.add(threadId)) {
      throw StateError('Thread restore is pending');
    }
    try {
      await _navigate((intent) async {
        final existing = await _readThread(threadId);
        if (!_ownsNavigation(intent)) return;
        _throwIfAccessBlocked(
          workspaceId: _workspaceIdForThread(threadId, existing),
          threadId: threadId,
        );
        final thread = await _api.restoreThread(threadId);
        if (!_ownsNavigation(intent)) return;
        _throwIfAccessBlocked(
          workspaceId: thread.workspaceId,
          threadId: thread.threadId,
        );
        _client.selection.selectThread(
          workspaceId: thread.workspaceId,
          threadId: thread.threadId,
        );
      });
    } finally {
      _restoringThreads.remove(threadId);
    }
  }

  /// Moves the current root or member before its removal is sent. The caller
  /// owns the command's lifetime. Directory reads use the original navigation
  /// generation and run independently of both command queues.
  Future<void> selectBeforeThreadRemoval(
    String rootThreadId, {
    required SessionDirectoryRow? root,
    required int navigationGeneration,
  }) async {
    final selection = _client.selection.state;
    final selectedId = selection.selectedThreadId;
    final workspaceId = selection.selectedProjectId;
    if (selectedId == null ||
        workspaceId == null ||
        !_ownsNavigation(navigationGeneration) ||
        (root != null && root.workspaceId != workspaceId)) {
      return;
    }
    try {
      if (selectedId != rootThreadId &&
          !await _isSelectedMemberOfRoot(
            selectedId,
            rootThreadId: rootThreadId,
            workspaceId: workspaceId,
            root: root,
          )) {
        return;
      }
    } catch (_) {
      // A failed membership read cannot establish that the current selection
      // belongs to the removal. The command can still proceed.
      return;
    }
    try {
      await _selectProjectDefault(workspaceId, navigationGeneration);
    } catch (_) {
      // Membership is known, but an eligible replacement could not be read.
      if (_ownsNavigation(navigationGeneration)) {
        _client.selection.selectProject(workspaceId);
      }
    }
    // AppGraph normally changes the presentation demand on selection. Release
    // the outgoing demand if it is still held for the removed member.
    if (_ownsNavigation(navigationGeneration + 1) &&
        _client.selection.state.selectedThreadId != selectedId &&
        _client.conversations.visibleThreadId.value == selectedId) {
      _client.conversations.setVisibleThread(null);
    }
  }

  Future<bool> _isSelectedMemberOfRoot(
    String selectedId, {
    required String rootThreadId,
    required String workspaceId,
    required SessionDirectoryRow? root,
  }) async {
    final agents = _client.project.state.agents?.values ?? const [];
    final selectedSession = AgentDirectoryQueries.sessionId(
      threadId: selectedId,
      agents: agents,
    );
    final targetSession =
        root?.sessionId ??
        agents
            .where(
              (agent) => agent.threadId == rootThreadId && agent.isRootAgent,
            )
            .firstOrNull
            ?.sessionId;
    if (selectedSession != null && targetSession != null) {
      return selectedSession == targetSession;
    }
    final selected = await _readThread(selectedId);
    if (selected == null ||
        !selected.isChildRow ||
        selected.workspaceId != workspaceId) {
      return false;
    }
    if (targetSession != null) return selected.sessionId == targetSession;
    final target = await _readThread(rootThreadId);
    return target != null &&
        target.isRootRow &&
        target.workspaceId == workspaceId &&
        target.sessionId == selected.sessionId;
  }

  Future<void> archiveProject(String workspaceId) {
    if (_client.selection.state.selectedProjectId == workspaceId) {
      _client.selection.beginNavigation();
    }
    return _lane.enqueue(() async {
      if (_selectedProjectBusy(workspaceId)) return;
      // Capture logical draft owners before directory removal can arrive.
      final draftOwners = _client.drafts.projectComposers(workspaceId);
      // Persist any debounced start-draft edits while the workspace is still active on the
      // backend; archived workspaces reject subsequent draft saves.
      await _client.drafts.startDraft.flushProject(workspaceId);
      if (_client.isClosed) return;
      await _api.archiveProject(workspaceId);
      if (_client.isClosed) return;
      await _client.drafts.discardProjectDrafts(workspaceId, draftOwners);
      if (_client.selection.state.selectedProjectId == workspaceId) {
        _client.conversations.setVisibleThread(null);
      }
    });
  }

  Future<List<String>> discoverSkills(String workspaceId) =>
      _lane.run(() async {
        final snapshot = await _api.discoverSkills(workspaceId);
        _requireSkillTarget(workspaceId, snapshot.workspaceId);
        return snapshot.skills;
      });

  Future<SkillSearchResultView> searchSkills(
    String workspaceId,
    String query, {
    int limit = 50,
  }) => _lane.run(() async {
    final result = await _api.searchSkills(workspaceId, query, limit: limit);
    _requireSkillTarget(workspaceId, result.workspaceId);
    return result;
  });

  void _requireSkillTarget(String requested, String received) {
    if (requested == received) return;
    throw const StudioFailure(
      code: StudioFailureCode.protocol,
      message: 'Skills response is for a different project',
      retryable: false,
      correlationId: 'client-skills-project',
    );
  }

  Future<ComputerUseDetection>? _computerUse;
  bool _detecting = false;
  Future<ComputerUseDetection> detectComputerUse({
    String? command,
    bool automatic = false,
  }) {
    if ((_detecting || automatic) && _computerUse != null) return _computerUse!;
    _detecting = true;
    return _computerUse = _lane
        .run(
          () => _api.detectComputerUse(command: command, automatic: automatic),
        )
        .catchError(
          (Object error) => ComputerUseDetection(
            ComputerUseStatus.failed,
            error: error.toString(),
          ),
        )
        .whenComplete(() => _detecting = false);
  }

  Future<McpDraft> mcpDocumentDraft(
    McpScope scope,
    String source, {
    McpForm? edit,
  }) => _lane.run(() => _api.mcpDocumentDraft(scope, source, edit: edit));

  Future<McpCatalogSnapshot> readMcpCatalog([
    McpScope scope = const McpScope.host(),
  ]) => _lane.run(() => _api.readMcpCatalog(scope));

  Future<McpCatalogSnapshot> reloadMcpCatalog([
    McpScope scope = const McpScope.host(),
  ]) => _lane.run(() => _api.reloadMcpCatalog(scope));

  Future<McpDocumentContent> readMcpDocument(McpDocumentRef document) =>
      _lane.run(() async {
        final content = await _api.readMcpDocument(document);
        if (content.document != document) {
          throw const StudioFailure(
            code: StudioFailureCode.protocol,
            message: 'MCP response is for a different document',
            retryable: false,
            correlationId: 'client-mcp-document',
          );
        }
        return content;
      });

  Future<McpDocumentCommitReceipt> createMcpDocument({
    required McpScope scope,
    required String id,
    required String rawToml,
  }) => _lane.run(() async {
    final receipt = await _api.createMcpDocument(
      scope: scope,
      id: id,
      rawToml: rawToml,
    );
    return receipt;
  });

  Future<McpDocumentCommitReceipt> updateMcpDocument({
    required McpDocumentRef document,
    required int expectedRevision,
    required String rawToml,
  }) => _lane.run(() async {
    final receipt = await _api.updateMcpDocument(
      document: document,
      expectedRevision: expectedRevision,
      rawToml: rawToml,
    );
    return receipt;
  });

  Future<McpDocumentCommitReceipt> deleteMcpDocument({
    required McpDocumentRef document,
    required int expectedRevision,
  }) => _lane.run(() async {
    final receipt = await _api.deleteMcpDocument(
      document: document,
      expectedRevision: expectedRevision,
    );
    return receipt;
  });

  Future<ThreadMcpStateSnapshot> reconnectThreadMcp({
    required String threadId,
    String? serverId,
  }) => _applyThreadMcp(
    threadId,
    () => _api.reconnectThreadMcp(threadId: threadId, serverId: serverId),
  );

  Future<ThreadLspStateSnapshot> readThreadLspState(String threadId) =>
      _lane.run(() => _api.readThreadLspState(threadId));

  Future<ThreadLspStateSnapshot> resetThreadLspServer({
    required String threadId,
    required String bindingId,
    required String serverId,
  }) => _lane.run(
    () => _api.resetThreadLspServer(
      threadId: threadId,
      bindingId: bindingId,
      serverId: serverId,
    ),
  );

  Future<void> probeLspServer(String workspaceId) => _lane.run(() async {
    await _api.probeLspServer(workspaceId);
  });

  Future<void> resetLspServer(LspProjectResetTarget target, String serverId) =>
      _lane.run(() async {
        await _api.resetLspServer(target, serverId);
      });

  Future<void> resetLspWorkspace(LspProjectResetTarget target) =>
      _lane.run(() async {
        await _api.resetLspWorkspace(target);
      });

  Future<void> retryRecovery() => _lane.run(() async {
    await _api.retryRecovery();
  });

  Future<void> cleanupPreservedWorktree(WorktreeRecoveryPreview worktree) =>
      _lane.run(() async {
        return _api.cleanupPreservedWorktree(
          ownerKind: worktree.ownerKind.id,
          ownerThreadId: worktree.ownerThreadId,
          expectedLeaseRevision: worktree.leaseRevision,
        );
      });

  Future<void> retryPersistence() => _lane.run(() async {
    final snapshot = await _api.retryPersistence();
    if (_client.isClosed) return;
    _client.persistence.applyState(snapshot);
  });

  /// raw 队列观测没有发布 revision，不写入 persistence store。
  Future<PersistenceQueueSnapshot> retryThreadHistory(
    String threadId,
    int faultGeneration,
  ) => _lane.run(() async {
    return _api.retryThreadHistory(threadId, faultGeneration);
  });

  Future<PersistenceQueueSnapshot> resumeThreadHistory(
    String threadId,
    int faultGeneration,
  ) => _lane.run(() async {
    final thread = await _readThread(threadId);
    _throwIfExecutionBlocked(
      workspaceId: _workspaceIdForThread(threadId, thread),
      threadId: threadId,
    );
    return _api.resumeThreadHistory(threadId, faultGeneration);
  });

  Future<ThreadMcpStateSnapshot> _applyThreadMcp(
    String threadId,
    Future<ThreadMcpStateSnapshot> Function() command,
  ) => _lane.run(() async {
    final snapshot = await command();
    // 回包必须属于被询问的逻辑线程；同一线程重开后由 Client 的单调时钟按
    // generation 丢弃迟到的旧实例快照，这里不再另设版本判断。
    if (!_client.isClosed && snapshot.threadId == threadId) {
      _client.threadMcp(threadId).apply(snapshot);
    }
    return snapshot;
  });

  bool _ownsNavigation(int intent) =>
      !_client.isClosed && _client.selection.isCurrentNavigation(intent);

  Future<void> _navigate(
    Future<void> Function(int intent) action, {
    bool standalonePreparation = false,
    int? preparationGeneration,
  }) {
    final intent = _client.selection.beginNavigation();
    _setStandalonePreparation(isPreparing: standalonePreparation, error: null);
    return _lane.enqueue(() async {
      try {
        if (!_ownsNavigation(intent)) return;
        try {
          await action(intent);
        } catch (_) {
          // Current failures stay visible. A superseded read must not deliver a
          // stale error to the menu after a newer navigation has been accepted.
          if (_ownsNavigation(intent)) rethrow;
        }
      } finally {
        if (preparationGeneration != null &&
            preparationGeneration == _standalonePreparationGeneration &&
            state.standalonePreparationInProgress) {
          _setStandalonePreparation(
            isPreparing: false,
            error: state.standalonePreparationError,
          );
        }
      }
    });
  }

  Future<bool> _selectProjectDefault(String workspaceId, int intent) async {
    final query = DirectoryQuery(workspaceId: workspaceId);
    String? cursor;
    do {
      if (!_ownsNavigation(intent)) return false;
      final frame = await _readThreads(query, DirectoryWindow(before: cursor));
      for (final candidateId in frame.threadIds) {
        if (!_ownsNavigation(intent)) return false;
        if (_client.threadCommands.isThreadRemovalPending(candidateId)) {
          continue;
        }
        final row = await _readThread(candidateId);
        if (!_ownsNavigation(intent)) return false;
        if (row != null &&
            row.isRootRow &&
            !row.archived &&
            row.workspaceId == workspaceId &&
            !_client.threadCommands.isThreadRemovalPending(candidateId) &&
            _accessBlocker(workspaceId: workspaceId, threadId: candidateId) ==
                null) {
          _client.selection.selectThread(
            workspaceId: workspaceId,
            threadId: candidateId,
          );
          return true;
        }
      }
      cursor = frame.nextCursor;
    } while (cursor != null);
    if (!_ownsNavigation(intent)) return false;
    _client.selection.selectProject(workspaceId);
    return true;
  }

  List<StudioAgentView> _sessionMembers(String sessionId) =>
      AgentDirectoryQueries.forSession(
        sessionId: sessionId,
        agents:
            _client.existingSessionAgents(sessionId)?.values ??
            _client.project.state.agents?.values ??
            const [],
      );

  bool _isRemovalPending(String threadId, {String? sessionId}) =>
      _client.threadCommands.isThreadRemovalPending(threadId) ||
      (sessionId != null &&
          _sessionMembers(sessionId).any(
            (agent) =>
                agent.isRootAgent &&
                _client.threadCommands.isThreadRemovalPending(agent.threadId),
          ));

  void _throwIfRemovalPending(String threadId, {String? sessionId}) {
    if (_isRemovalPending(threadId, sessionId: sessionId)) {
      throw StateError('Thread removal is pending');
    }
  }

  Future<SessionDirectoryRow?> _readThread(String threadId) async {
    final observation = _client.threadDirectory.observeThread(threadId);
    try {
      var state = observation.state.value;
      if (state.isLoading) {
        state = await observation.state.waitFor((value) => !value.isLoading);
      }
      if (state.error case final error?) throw error;
      return state.frame?.row;
    } finally {
      await observation.release();
    }
  }

  Future<SessionDirectoryRow> _requireThread(String threadId) async {
    final row = await _readThread(threadId);
    if (row != null) return row;
    throw StudioFailure(
      code: StudioFailureCode.notFound,
      message: 'Thread metadata is unavailable: $threadId',
      retryable: false,
      correlationId: 'client-thread-metadata',
    );
  }

  Future<ThreadDirectoryFrame> _readThreads(
    DirectoryQuery query,
    DirectoryWindow window,
  ) async {
    final observation = _client.threadDirectory.observeThreads(query, window);
    try {
      var state = observation.state.value;
      if (state.isLoading) {
        state = await observation.state.waitFor((value) => !value.isLoading);
      }
      if (state.error case final error?) throw error;
      final frame = state.frame;
      if (frame == null) {
        throw StateError('Directory observation closed without a frame');
      }
      return frame;
    } finally {
      await observation.release();
    }
  }

  bool _selectedProjectBusy(String workspaceId) {
    final selection = _client.selection.state;
    if (selection.selectedProjectId != workspaceId) return false;
    final threadId = selection.selectedThreadId;
    if (threadId == null) return false;
    return _client.conversations
            .session(threadId)
            .state
            .activeTurn
            ?.state
            .isBusy ??
        false;
  }

  StudioRecoveryIssue? _accessBlocker({
    required String? workspaceId,
    String? threadId,
  }) => recoveryIssueBlockingAccess(
    _client.recoverySnapshot?.values ?? const [],
    workspaceId: workspaceId,
    threadId: threadId,
  );

  StudioRecoveryIssue? _executionBlocker({
    required String? workspaceId,
    String? threadId,
  }) => recoveryIssueBlockingExecution(
    _client.recoverySnapshot?.values ?? const [],
    workspaceId: workspaceId,
    threadId: threadId,
  );

  void _throwIfAccessBlocked({required String? workspaceId, String? threadId}) {
    final issue = _accessBlocker(workspaceId: workspaceId, threadId: threadId);
    if (issue != null) throw issue.blockedFailure();
  }

  void _throwIfExecutionBlocked({
    required String? workspaceId,
    String? threadId,
  }) {
    final issue = _executionBlocker(
      workspaceId: workspaceId,
      threadId: threadId,
    );
    if (issue != null) throw issue.blockedFailure();
  }

  String? _workspaceIdForThread(
    String threadId,
    SessionDirectoryRow? metadata,
  ) {
    final directoryProjectId = metadata?.workspaceId;
    if (directoryProjectId != null) return directoryProjectId;
    final workspaceProjectId = _client.conversations
        .sessionState(threadId)
        ?.workspace
        ?.thread
        .workspaceId;
    if (workspaceProjectId != null) return workspaceProjectId;
    final selection = _client.selection.state;
    return selection.selectedThreadId == threadId
        ? selection.selectedProjectId
        : null;
  }

  bool _shouldActivateProject(String workspaceId) =>
      _executionBlocker(workspaceId: workspaceId) == null;

  void _setStandalonePreparation({
    required bool isPreparing,
    required String? error,
  }) {
    if (state.standalonePreparationInProgress == isPreparing &&
        state.standalonePreparationError == error) {
      return;
    }
    state = state.copyWith(
      standalonePreparationInProgress: isPreparing,
      standalonePreparationError: error,
    );
  }

  StudioTransport get _api => _client.transport;
}

class DirectoryCommandState {
  const DirectoryCommandState({
    this.loadMoreError,
    this.standalonePreparationInProgress = false,
    this.standalonePreparationError,
  });

  final String? loadMoreError;
  final bool standalonePreparationInProgress;
  final String? standalonePreparationError;

  DirectoryCommandState copyWith({
    Object? loadMoreError = _directoryCommandUnchanged,
    bool? standalonePreparationInProgress,
    Object? standalonePreparationError = _directoryCommandUnchanged,
  }) => DirectoryCommandState(
    loadMoreError: identical(loadMoreError, _directoryCommandUnchanged)
        ? this.loadMoreError
        : loadMoreError as String?,
    standalonePreparationInProgress:
        standalonePreparationInProgress ?? this.standalonePreparationInProgress,
    standalonePreparationError:
        identical(standalonePreparationError, _directoryCommandUnchanged)
        ? this.standalonePreparationError
        : standalonePreparationError as String?,
  );

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is DirectoryCommandState &&
          loadMoreError == other.loadMoreError &&
          standalonePreparationInProgress ==
              other.standalonePreparationInProgress &&
          standalonePreparationError == other.standalonePreparationError;

  @override
  int get hashCode => Object.hash(
    loadMoreError,
    standalonePreparationInProgress,
    standalonePreparationError,
  );
}

const _directoryCommandUnchanged = Object();
