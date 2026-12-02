import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_timeline_view_model.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import 'agy_host_trace.dart';
import 'agy_host_evidence.dart';
import 'agy_remote_workspace.dart';
import 'agy_submission_evidence.dart';
import 'production_studio_harness.dart';

Future<void> runAgyAcceptancePhases({
  required ProductionStudioScene scene,
  required AcpConversationSession owner,
  required AgyRemoteWorkspace? remote,
  required String? command,
  required String marker,
  required String childProfileId,
  required Map<String, Object?> evidence,
  required Future<void> Function(String) record,
  required Future<void> Function() closeHarness,
}) => _Phases(
  scene,
  owner,
  remote,
  command,
  marker,
  childProfileId,
  evidence,
  record,
  closeHarness,
).run();

final class _Phase {
  const _Phase(this.id, this.marker, this.prompt);
  final String id;
  final String marker;
  final String prompt;
}

final class _Phases {
  _Phases(
    this.scene,
    this.owner,
    this.remote,
    this.command,
    this.marker,
    this.childProfileId,
    this.evidence,
    this.record,
    this.closeHarness,
  );
  final ProductionStudioScene scene;
  final AcpConversationSession owner;
  final AgyRemoteWorkspace? remote;
  final String? command;
  final String marker;
  final String childProfileId;
  final Map<String, Object?> evidence;
  final Future<void> Function(String) record;
  final Future<void> Function() closeHarness;
  final AgyLocalProcesses processes = AgyLocalProcesses();
  final List<Map<String, Object?>> samplingErrors = [];
  final List<Map<String, Object?>> cleanupErrors = [];
  Future<void> samples = Future.value();
  String phase = 'before-first-prompt';
  AcpRunIdView? admittedRun;
  final Set<AcpRunIdView> observedRuns = {};
  AgySubmissionEvidence? submission;
  Object? watchError;
  StackTrace? watchStack;
  AgyHostEvidenceLog? hostEvidence;
  final List<AgyHostRecord> rootDomainCalls = [];
  final Map<String, List<AgyHostRecord>> childDomainCalls = {};

  void checkWatch() {
    if (watchError case final error?) {
      Error.throwWithStackTrace(error, watchStack!);
    }
  }

  String get threadId => owner.state.target!.threadId;
  Set<String> get markers =>
      remote == null ? {marker} : {'${marker}A', '${marker}B', '${marker}C'};
  Set<String> get safeCommands => remote == null
      ? {}
      : {
          for (final kind in ['stdin', 'cancel', 'shutdown'])
            remote!.processCommand(kind),
          'cat input-token.txt',
          'cat cancel.proc cancel-child.proc',
          'pwd -P > command-cwd.txt; uname -s > command-system.txt',
        };

  Future<void> sample({bool requireAgy = false}) async {
    if (remote == null) return;
    await processes.capture(command!, requireAgy: requireAgy);
  }

  Future<void> snapshot(String name) async {
    final state = owner.state;
    final calls = AgyHostTrace(state.content)
        .diagnostics(safeCommands: safeCommands, markers: markers);
    String? hostEvidenceReadErrorType;
    try {
      await hostEvidence?.read();
    } catch (error) {
      // Preserve the ACP snapshot even when the independent Host log is unreadable.
      hostEvidenceReadErrorType = error.runtimeType.toString();
    }
    final pending = calls
        .where(
          (call) =>
              call['status'] == 'pending' || call['status'] == 'inProgress',
        )
        .toList();
    final data = <String, Object?>{
      'phase': phase,
      'checkpoint': name,
      'utc': DateTime.now().toUtc().toIso8601String(),
      'target': {
        'sessionId': state.target?.sessionId,
        'agentId': state.target?.agentId,
        'threadId': state.target?.threadId,
        'instance': state.target?.instance.toString(),
      },
      'acpSessionId': state.remoteSessionId?.value,
      'admittedRun': _run(admittedRun),
      'observedAcceptedRuns': observedRuns.map(_run).toList(),
      'activeRun': _run(state.activeRun),
      'lastCompleted': _completed(state.lastCompleted),
      'sendPending': state.sendPending,
      'configPending': state.configPending,
      'permissionCount': state.pendingPermissions.length,
      'errorType': state.error?.runtimeType.toString(),
      'observationGap': state.observationGap?.name,
      'disconnected': state.disconnected,
      'observationEnded': state.observationEnded,
      'toolCalls': calls,
      'pendingToolCalls': pending,
      'lastInProgressToolCall': pending.isEmpty ? null : pending.last,
      'unknownStatusToolCallIds': [
        for (final call in calls)
          if (call['status'] == null) call['toolCallId'],
      ],
      'lastFormalToolCall': calls.isEmpty ? null : calls.last,
      'localOwnedProcesses': processes.evidence,
      'samplingErrors': samplingErrors,
      'watchErrorType': watchError?.runtimeType.toString(),
      'userInputEvidence': submission?.diagnostics(),
      'hostEvidenceReadErrorType': hostEvidenceReadErrorType,
      'lastCompleteHostLogSnapshot': hostEvidence?.diagnostics(
        safeCommands,
        markers,
      ),
    };
    await File(p.join(scene.harness.artifacts.path, '$name.json'))
        .writeAsString(
          const JsonEncoder.withIndent('  ').convert(data),
          flush: true,
        );
  }

  Future<Map<String, Object?>> hostMcpBoundary() async {
    try {
      final info = await scene.graph.client.acpSessions.readAgentInfo(
        owner.state.target!,
      );
      final hostMcp = info.hostMcp;
      return {
        'injected': hostMcp?.injected,
        'transport': switch (hostMcp?.transport) {
          'http' => 'http',
          'stdio' => 'stdio',
          _ => null,
        },
        'toolCount': hostMcp?.toolCount,
        'observedToolCalls': hostMcp?.observedToolCalls,
        'peerAdvertisesHttp': info.capabilities?.mcpHttp,
        'workspaceIsSshRemote': info.workspace?.isSshRemote,
      };
    } catch (error) {
      return {'readErrorType': error.runtimeType.toString()};
    }
  }

  Future<void> run() async {
    final target = owner.state.target!;
    final session = owner.state.remoteSessionId;
    final observedCalls = <String>{};
    final watch = owner.source.watch((state) {
      try {
        submission?.observe(state);
        if (state.activeRun case final run?) {
          admittedRun ??= run;
          observedRuns.add(run);
        }
        // Event-driven incremental process sampling, including a child while its
        // wait_agent call is in flight. Keep and join every sampling future.
        for (final call in state.content.whereType<AcpConversationToolItem>()) {
          final key = '${call.toolCallId.value}:${call.fields.status?.name}';
          if (!observedCalls.add(key)) continue;
          final sampledPhase = phase;
          samples = samples.then((_) async {
            try {
              await sample();
            } catch (error) {
              samplingErrors.add({
                'phase': sampledPhase,
                'toolCallId': call.toolCallId.value,
                'errorType': error.runtimeType.toString(),
              });
            }
          });
        }
      } catch (error, stack) {
        // LatestValue routes listener exceptions to the Zone. Retain the
        // original failure here and surface it in the awaited phase flow.
        watchError ??= error;
        watchStack ??= stack;
      }
    });
    Object? primary;
    StackTrace? primaryStack;
    try {
      if (remote != null) {
        if (Platform.environment['RUST_LOG'] != agyHostEvidenceFilter) {
          throw StateError(
            'Remote acceptance requires the isolated Host TRACE filter',
          );
        }
        final home = Platform.environment['ANYWORK_HOME'];
        if (home == null) throw StateError('Missing isolated Studio home');
        hostEvidence = AgyHostEvidenceLog(
          home: Directory(home),
          guiPid: pid,
          rootCaller: target.agentId,
        );
        await hostEvidence!.read();
        evidence['businessResultSource'] = 'host-domain-trace';
      }
      await sample(requireAgy: remote != null);
      await snapshot('before-first-prompt');
      final stages = remote == null
          ? [_Phase('text', marker, 'hi')]
          : [
              _Phase('A', '${marker}A', remote!.promptA('${marker}A')),
              _Phase(
                'B',
                '${marker}B',
                remote!.promptB('${marker}B', childProfileId),
              ),
              _Phase('C', '${marker}C', remote!.promptC('${marker}C')),
            ];
      final results = <String, Object?>{};
      evidence['phases'] = results;
      for (final stage in stages) {
        expect(owner.state.target, target);
        expect(owner.state.remoteSessionId, session);
        results[stage.id] = await runPhase(stage);
        expect(cleanupErrors, isEmpty);
      }
      if (remote != null) {
        // Re-check all phase-specific evidence with the original markers, not
        // the latest phase's marker or idle state.
        evidence['finalPhaseAReadback'] = await remote!.verifyPhaseA(
          '${marker}A',
        );
        evidence['finalPhaseBReadback'] = await remote!.verifyPhaseB(
          '${marker}B',
        );
        evidence['runningBeforeClose'] = await remote!.verifyShutdownStarted();
        final trace = AgyHostTrace(owner.state.content);
        evidence['finalHostToolCalls'] = trace.verifyCompletedHostCalls();
        final domain = AgyHostCalls(rootDomainCalls)..verifyGeneratedResults();
        evidence['finalHostDomainCalls'] = domain.diagnostics(
          safeCommands,
          markers,
        );
        evidence['finalTasks'] = domain.verifyTasks(
          '${marker}A',
          remote!.processCommand,
        );
        evidence['finalChild'] = domain.verifyChild(
          childProfileId,
          '${marker}B',
          target.agentId,
        );
        evidence['finalShutdownTask'] = domain.verifyShutdown(
          remote!.processCommand('shutdown'),
        );
      }
      checkWatch();
      expect(samplingErrors, isEmpty);
      expect(scene.tester.takeException(), isNull);
    } catch (error, stack) {
      primary = error;
      primaryStack = stack;
      evidence['failureType'] = error.runtimeType.toString();
    } finally {
      try {
        watch.cancel();
      } catch (error) {
        cleanupErrors.add({
          'stage': 'stop-process-sampling',
          'errorType': error.runtimeType.toString(),
        });
      }
      await samples;
      await guard('pre-close-sample', () => sample());
      await guard('pre-close-state', () => snapshot('before-member-close'));
      if (remote != null) {
        await guard('pre-close-remote-identities', () async {
          evidence['remoteOwnedBeforeClose'] = await remote!.observeProcesses();
        });
      }
      // A test wait timing out never cancels the accepted business future.
      // Close the actual member and await its public reclamation receipt.
      await guard('close-member', () async {
        final close = await owner.closeMember();
        evidence['acpClose'] = {
          'localComplete': close.localComplete,
          'sdkFinished': close.sdkFinished,
          'cleanupTimedOut': close.cleanupTimedOut,
          'unfinishedControls': close.unfinishedControls,
          'unfinishedPrompt': _run(close.unfinishedPrompt),
          'lastCompleted': _completed(close.lastCompleted),
          'ownerFailureThreadIds': close.ownerFailures
              .map((f) => f.threadId)
              .toList(),
          'remoteCloseErrorPresent': close.remoteCloseError != null,
          'sdkErrorPresent': close.sdkError != null,
          'driverErrorPresent': close.driverError != null,
        };
        await record('explicit-acp-close-returned');
        expect(close.localComplete, isTrue);
        expect(
          close.sdkFinished,
          isFalse,
          reason: '关闭会话成员不关闭账号共享的 SDK 连接，连接由应用退出统一回收',
        );
        expect(close.cleanupTimedOut, isFalse);
        expect(close.unfinishedControls, isFalse);
        expect(close.unfinishedPrompt, isNull);
        expect(close.ownerFailures, isEmpty);
        // Peer protocol close is capability-dependent; its diagnostic is recorded
        // above and cannot replace or invalidate independently confirmed local cleanup.
        expect(close.sdkError, isNull);
        expect(close.driverError, isNull);
      });
      await guard('dispose-scene', scene.dispose);
      await guard('harness-shutdown', () async {
        await closeHarness();
        evidence['harnessShutdownCompleted'] = true;
      });
      if (hostEvidence != null) {
        await guard('host-evidence-after-close', () async {
          evidence['hostEvidenceAfterClose'] = await hostEvidence!
              .verifyDrained();
        });
      }
      if (remote != null) {
        await guard('remote-process-exit', () async {
          evidence['remoteExitedAfterClose'] = await remote!
              .verifyClosedProcesses(requireShutdown: primary == null);
        });
        await guard('local-process-exit', () async {
          await processes.verifyClosed();
          evidence['localOwnedExited'] = true;
        });
      }
      evidence['localOwnedProcesses'] = processes.evidence;
      evidence['localProcessExitChecks'] = processes.exitEvidence;
      evidence['remoteProcessExitChecks'] = remote?.exitEvidence;
      evidence['cleanupErrors'] = cleanupErrors;
      evidence['samplingErrors'] = samplingErrors;
      evidence['watchErrorType'] = watchError?.runtimeType.toString();
      evidence['verdict'] =
          primary == null &&
              watchError == null &&
              cleanupErrors.isEmpty &&
              samplingErrors.isEmpty
          ? (remote == null
                ? 'text-scenario-passed'
                : 'acp-remote-scenario-passed')
          : 'failed';
      await guard('final-report', () => record('scenario-finally-complete'));
    }
    if (primary != null) Error.throwWithStackTrace(primary, primaryStack!);
    expect(cleanupErrors, isEmpty);
    expect(samplingErrors, isEmpty);
    checkWatch();
  }

  Future<void> guard(String stage, Future<void> Function() action) async {
    try {
      await action();
    } catch (error) {
      cleanupErrors.add({
        'stage': stage,
        'errorType': error.runtimeType.toString(),
      });
    }
  }

  Future<Map<String, Object?>> runPhase(_Phase spec) async {
    checkWatch();
    submission = null;
    phase = spec.id;
    admittedRun = null;
    observedRuns.clear();
    final promptCountBeforePhase = evidence['promptCount'] as int;
    final before = owner.state.lastCompleted;
    final beforeSequence = before?.completionSequence ?? BigInt.zero;
    final previousCalls = owner.state.content
        .whereType<AcpConversationToolItem>()
        .map((call) => call.toolCallId)
        .toSet();
    final draft = scene.graph.client.drafts.composer(threadId);
    final result = <String, Object?>{
      'marker': spec.marker,
      'previousCompleted': _completed(before),
      'deadlineSeconds': remote == null ? 120 : 240,
      'verdict': 'running',
    };
    (evidence['phases'] as Map<String, Object?>)[spec.id] = result;
    try {
      expect(owner.state.activeRun, isNull);
      expect(owner.state.sendPending, isFalse);
      checkWatch();
      final input = find.byKey(
        ValueKey(AcpViewKeyValues.composerInput(threadId)),
      );
      if (remote != null && draft.state.draft != spec.prompt) {
        await scene.tester.enterText(input, spec.prompt);
        await scene.tester.pumpAndSettle();
      }
      await sample();
      await snapshot('phase-${spec.id}-before-send');
      if (remote != null) {
        result['hostMcpBeforeSubmit'] = await hostMcpBoundary();
      }
      await record('phase-${spec.id}-dispatch-once');
      checkWatch();
      final beforeClick = owner.state;
      final earlierUserRows = <String>{
        if (remote == null)
          for (final row in mapAcpTimelineRows(
            threadId: threadId,
            content: beforeClick.content,
            running: false,
          ))
            if (row case AcpTimelineMessageRow(item: AcpTimelineUserMessage()))
              row.id,
      };
      final observed = AgySubmissionEvidence(
        expectedPrompt: spec.prompt,
        composerTextBeforeClick: scene.tester
            .widget<TextField>(input)
            .controller!
            .text,
        draftTextBeforeClick: draft.state.draft,
        before: beforeClick,
      );
      submission = observed;
      observed.verifyInput();
      await scene.tester.tap(
        find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction(threadId))),
      );
      await scene.until(
        () {
          checkWatch();
          final state = owner.state;
          expect(
            state.error == null,
            isTrue,
            reason: 'ACP owner error; see redacted phase state',
          );
          expect(state.observationGap, isNull);
          expect(state.disconnected, isFalse);
          expect(state.observationEnded, isFalse);
          if (state.pendingPermissions.isNotEmpty) {
            throw StateError(
              'Unexpected permission request; no automatic approval',
            );
          }
          final completed = state.lastCompleted;
          if (observedRuns.length > 1) {
            throw StateError('More than one accepted run in phase ${spec.id}');
          }
          return admittedRun != null &&
              admittedRun != before?.run &&
              completed != null &&
              completed.run == admittedRun &&
              completed.completionSequence > beforeSequence &&
              state.activeRun == null;
        },
        'phase ${spec.id} original new-run completion',
        timeout: Duration(seconds: remote == null ? 120 : 240),
      );
      final completed = owner.state.lastCompleted!;
      result['completion'] = _completed(completed);
      checkWatch();
      observed.verify();
      expect(completed.run, admittedRun);
      expect(completed.completionSequence, greaterThan(beforeSequence));
      expect(completed.result, isA<AcpSuccessView<AcpPromptResponseView>>());
      final stop = (completed.result as AcpSuccessView<AcpPromptResponseView>)
          .value
          .stopReason;
      expect(stop, AcpStopReasonView.endTurn);
      expect(owner.state.sendPending, isFalse);
      expect(draft.state.draft, isEmpty);
      final newContent = owner.state.content.skip(observed.contentStartIndex);
      final assistants = newContent
          .whereType<AcpConversationMessageItem>()
          .where(
            (message) => message.kind == AcpConversationMessageKind.assistant,
          )
          .toList();
      final finalText = assistants.isEmpty
          ? null
          : _text(assistants.last).trim();
      final markerOccurrences = RegExp(
        '(?:^|[^A-Za-z0-9_-])${RegExp.escape(spec.marker)}'
        r'(?=$|[^A-Za-z0-9_-])',
      ).allMatches(finalText ?? '').length;
      if (remote != null) {
        result['finalAssistantMarker'] = {
          'assistantEntries': assistants.length,
          'trimmedMatchesExactly': finalText == spec.marker,
          'distinctMarkerOccurrences': markerOccurrences,
        };
        result['hostMcpAtCompletion'] = await hostMcpBoundary();
      }
      expect(assistants, isNotEmpty);
      if (remote == null) {
        expect(finalText, isNotEmpty);
      }
      final trace = AgyHostTrace(
        owner.state.content.where(
          (item) =>
              item is AcpConversationToolItem &&
              !previousCalls.contains(item.toolCallId),
        ),
      );
      if (remote != null) {
        result['hostToolCalls'] = trace.verifyCompletedHostCalls();
        final domain = await hostEvidence!.matchPhase(
          trace,
          owner.state.target!.agentId,
        );
        rootDomainCalls.addAll(domain.records);
        result['hostCollectionMatch'] = domain.collectionEvidence;
        result['hostDomainCalls'] = domain.diagnostics(safeCommands, markers);
        domain.verifyGeneratedResults();
        switch (spec.id) {
          case 'A':
            result['taskLifecycle'] = domain.verifyTasks(
              spec.marker,
              remote!.processCommand,
            );
            result['readback'] = await remote!.verifyPhaseA(spec.marker);
          case 'B':
            final child = domain.verifyChild(
              childProfileId,
              spec.marker,
              owner.state.target!.agentId,
            );
            result['childReport'] = child;
            final childId = child['agentId'] as String;
            hostEvidence!.bindCaller(childId);
            final childCalls = await hostEvidence!.claimChild(
              childId,
              child['childObservedHostToolCalls'] as int,
            );
            childDomainCalls[childId] = childCalls.records;
            result['childHostDomainCalls'] = childCalls.diagnostics(
              safeCommands,
              markers,
            );
            childCalls.verifyGeneratedResults();
            result['readback'] = await remote!.verifyPhaseB(spec.marker);
          case 'C':
            result['shutdownTask'] = domain.verifyShutdown(
              remote!.processCommand('shutdown'),
            );
            result['rootHostCounter'] = domain.verifyCallerCounter(
              owner.state.target!.agentId,
              rootDomainCalls.length,
            );
            result['readback'] = await remote!.verifyShutdownStarted();
        }
        result['hostEvidenceDrained'] = await hostEvidence!.verifyDrained();
        // The marker associates the answer with the original phase. The Host
        // results and independent readback establish what the phase performed.
        expect(
          markerOccurrences,
          1,
          reason: 'Final assistant reply needs one distinct phase marker',
        );
      }
      final rows = mapAcpTimelineRows(
        threadId: threadId,
        content: owner.state.content,
        running: false,
      );
      final assistantIndex = rows.lastIndexWhere(
        (row) =>
            row is AcpTimelineMessageRow &&
            row.item is AcpTimelineAssistantMessage,
      );
      expect(assistantIndex, greaterThanOrEqualTo(0));
      Finder rowAt(int index) => find.descendant(
        of: find.byType(AcpConversationContentView),
        matching: find.byKey(ValueKey(rows[index].id)),
      );
      final assistantItem = rowAt(assistantIndex);
      final scrollable = find
          .descendant(
            of: find.byType(AcpConversationContentView),
            matching: find.byType(Scrollable),
          )
          .first;
      await scene.tester.scrollUntilVisible(
        assistantItem,
        -250,
        scrollable: scrollable,
        maxScrolls: 20,
      );
      await scene.until(
        () => find
            .descendant(
              of: assistantItem,
              matching: find.textContaining(
                remote == null ? RegExp(r'\S') : spec.marker,
                findRichText: true,
              ),
            )
            .evaluate()
            .isNotEmpty,
        'phase ${spec.id} final assistant reply rendered',
      );
      await scene.capture('agy-live-phase-${spec.id.toLowerCase()}-response');
      if (remote == null) {
        final userIndex = rows.lastIndexWhere(
          (row) =>
              !earlierUserRows.contains(row.id) &&
              switch (row) {
                AcpTimelineMessageRow(
                  item: AcpTimelineUserMessage(:final blocks),
                ) =>
                  blocks.whereType<AcpTextBlockPresentation>().any(
                    (block) => block.text.contains(spec.prompt),
                  ),
                _ => false,
              },
        );
        expect(userIndex, greaterThanOrEqualTo(0));
        final userItem = rowAt(userIndex);
        await scene.tester.scrollUntilVisible(
          userItem,
          250,
          scrollable: scrollable,
        );
        expect(
          find.descendant(
            of: userItem,
            matching: find.textContaining(spec.prompt, findRichText: true),
          ),
          findsWidgets,
        );
      }
      result['verdict'] = 'passed';
      return result;
    } catch (error) {
      result['verdict'] = 'failed';
      result['failureType'] = error.runtimeType.toString();
      await guard(
        'phase-${spec.id}-failure-state',
        () => snapshot('phase-${spec.id}-timeout-or-error'),
      );
      rethrow;
    } finally {
      evidence['promptCount'] =
          promptCountBeforePhase + (submission?.sendPendingRises ?? 0);
      result['userInputEvidence'] = submission?.diagnostics();
      evidence['lastPhaseResult'] = result;
      await samples;
      await guard('phase-${spec.id}-final-sample', () => sample());
      if (remote != null) {
        await guard('phase-${spec.id}-remote-identities', () async {
          evidence['remoteOwnedProcesses'] = await remote!.observeProcesses();
        });
      }
      await guard(
        'phase-${spec.id}-final-state',
        () => snapshot('phase-${spec.id}-finally'),
      );
      await guard(
        'phase-${spec.id}-final-report',
        () => record('phase-${spec.id}-finally'),
      );
    }
  }
}

String _text(AcpConversationMessageItem item) => item.chunks
    .map((chunk) => chunk.content)
    .whereType<AcpTextContentView>()
    .map((block) => block.text)
    .join();

Map<String, Object?>? _run(AcpRunIdView? run) => run == null
    ? null
    : {
        'instance': run.instance.toString(),
        'sequence': run.sequence.toString(),
      };

Map<String, Object?>? _completed(AcpCompletedRunView? completed) =>
    completed == null
    ? null
    : {
        'run': _run(completed.run),
        'completionSequence': completed.completionSequence.toString(),
        'resultType': completed.result.runtimeType.toString(),
        'result': switch (completed.result) {
          AcpSuccessView<AcpPromptResponseView>(:final value) => {
            'kind': 'success',
            'stopReason': value.stopReason.name,
          },
          AcpFailureView<AcpPromptResponseView>(:final error) => {
            'kind': 'failure',
            'failureKind': error.kind.name,
            'rpcCode': error.rpcCode,
          },
        },
        'truncated': completed.truncated,
      };
