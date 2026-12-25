import 'dart:io';

import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_composer_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/shell/sidebar/sidebar_views.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'agy_host_evidence.dart';
import 'production_studio_harness.dart';

// This explicit live branch uses the existing disposable fixture, production
// Composer and capture boundary. No login, direct peer RPC or screenshot path.
void requireAgyParkEnvironment(Map<String, String> environment) {
  const incompatible = {
    'ANYWORK_AGY_RESTART_PHASE',
    'ANYWORK_AGY_USAGE_ONLY',
    'ANYWORK_AGY_TITLE_ONLY',
    'ANYWORK_AGY_DRAFT_ONLY',
    'ANYWORK_AGY_PROGRAM_ONLY',
    'ANYWORK_AGY_STATISTICS_ONLY',
    'ANYWORK_AGY_LOAD_THREAD',
    'ANYWORK_AGY_LOAD_SESSION',
    'ANYWORK_AGY_SSH_ALIAS',
    'ANYWORK_AGY_SSH_TARGET',
    'ANYWORK_AGY_MANAGED',
  };
  if (!Platform.isLinux || incompatible.any(environment.containsKey)) {
    throw StateError(
      'Park-only requires local, non-managed Linux New and no other AGY '
      'scenario flags. The controlled Host command uses POSIX sleep.',
    );
  }
}

List<AcpSelectOptionView> _values(AcpSelectConfigView select) =>
    switch (select.options) {
      AcpUngroupedOptionsView(:final options) => options,
      AcpGroupedOptionsView(:final groups) => [
        for (final group in groups) ...group.options,
      ],
    };

Future<void> runAgyParkOnly({
  required ProductionStudioScene scene,
  required String draftThreadId,
  required StudioProject project,
  required List<AcpSessionConfigOptionView>? options,
  required Directory home,
  required Map<String, Object?> evidence,
  required Future<void> Function(String) record,
  required Future<void> Function() closeHarness,
}) async {
  evidence.addAll({
    'kind': 'agy-helium-park-only',
    'promptCount': 0,
    'submitClickCount': 0,
    'promptAccepted': false,
    'functionalResult': 'pending',
  });
  try {
    await _runAgyParkOnly(
      scene: scene,
      draftThreadId: draftThreadId,
      project: project,
      options: options,
      home: home,
      evidence: evidence,
      record: record,
      closeHarness: closeHarness,
    );
  } catch (error) {
    final start = find.byType(AcpStartComposerView);
    final composer = start.evaluate().length == 1
        ? scene.tester.widget<AcpStartComposerView>(start).state
        : null;
    final owner = scene.graph.client.acpSessions
        .conversationForThread(draftThreadId)
        ?.state;
    _recordPromptAdmission(evidence, owner);
    evidence.addAll({
      'verdict': 'failed',
      'functionalResult': 'failed',
      'failedStage': evidence['stage'],
      'failureType': error.runtimeType.toString(),
      'failure': error.toString(),
      'composerFailure': {
        'message': composer?.failureMessage,
        'canCreate': composer?.canCreate,
        'submitting': composer?.submitting,
        'preparing': composer?.preparing,
        'draftFrozen': composer?.draftFrozen,
        'textLength': composer?.text.length,
        'attachmentError': scene.graph.client.drafts.attachments.state
            .newThread(project.id)
            .failure
            ?.toString(),
        'ownerError': owner?.error?.toString(),
        'ownerReady': owner?.ready,
        'openPending': owner?.openPending,
        'sendPending': owner?.sendPending,
      },
    });
    await record('helium-park-acceptance-failed');
    rethrow;
  }
}

// A click and a ready business session do not prove prompt admission. Only an
// observed run/receipt for this original draft may increase the prompt count.
void _recordPromptAdmission(
  Map<String, Object?> evidence,
  AcpConversationState? state,
) {
  if (state == null || evidence['promptAccepted'] == true) return;
  AcpRunIdView? run =
      state.activeRun ??
      state.lastCompleted?.run ??
      state.activity.stoppableRun;
  for (final item in state.content.whereType<AcpConversationMessageItem>()) {
    if (item.kind == AcpConversationMessageKind.user) run ??= item.run;
  }
  if (run == null) return;
  evidence.addAll({
    'promptCount': 1,
    'promptAccepted': true,
    'firstAdmittedRun': {
      'instance': run.instance.toString(),
      'sequence': run.sequence.toString(),
    },
  });
}

String _replyText(AcpConversationMessageItem item) => mapAcpMessageBlocks(
  item,
  itemId: 'park-reply',
).whereType<AcpTextBlockPresentation>().map((block) => block.text).join();

Future<void> _runAgyParkOnly({
  required ProductionStudioScene scene,
  required String draftThreadId,
  required StudioProject project,
  required List<AcpSessionConfigOptionView>? options,
  required Directory home,
  required Map<String, Object?> evidence,
  required Future<void> Function(String) record,
  required Future<void> Function() closeHarness,
}) async {
  final tester = scene.tester;
  final client = scene.graph.client;
  final draft = client.drafts.startDraft;
  // Select only an actual peer-provided Helium option; never guess a model ID
  // or silently fall back to the account's default model.
  final candidates =
      [
        for (final option in options ?? <AcpSessionConfigOptionView>[])
          if (option.category?.kind == AcpConfigCategoryKindView.model ||
              option.id.value == 'model')
            if (option.kind case final AcpSelectConfigView select)
              for (final value in _values(select))
                if (value.value.value.toLowerCase().contains('helium') ||
                    value.name.toLowerCase().contains('helium'))
                  (option: option, value: value),
      ]..sort((a, b) {
        final aPreferred = a.value.value.value == 'gemini-helium-high';
        final bPreferred = b.value.value.value == 'gemini-helium-high';
        if (aPreferred != bPreferred) return aPreferred ? -1 : 1;
        return a.value.value.value.compareTo(b.value.value.value);
      });
  expect(candidates, isNotEmpty, reason: 'Peer did not offer a Helium model');
  final selected = candidates.first;
  await tester.tap(
    find.descendant(
      of: find.byKey(
        ValueKey(AcpViewKeyValues.configControl(selected.option.id.value)),
      ),
      matching: find.byType(TextButton),
    ),
  );
  await tester.pumpAndSettle();
  await tester.tap(
    find.byKey(
      ValueKey(
        AcpViewKeyValues.configChoice(
          selected.option.id.value,
          selected.value.value.value,
        ),
      ),
    ),
  );
  await scene.until(
    () =>
        (draft.acpSelections[selected.option.id] as AcpSelectConfigValueView?)
            ?.value ==
        selected.value.value,
    'explicit Helium model selected through the draft UI',
  );
  final marker = 'AGYPARK${DateTime.now().microsecondsSinceEpoch}';
  final targetMarker = '${marker}TARGET';
  final resumedMarker = '${marker}RESUMED';
  final finalMarker = '${marker}DONE';
  String source(int seconds, String output) =>
      "local pid = tools.exec({command='sleep $seconds; printf $output', "
      "purpose='Run a controlled disposable acceptance delay'})\n"
      'return proc.wait(pid)';
  // Official Lua Program timing: disable interim task_tick notifications.
  // Completion still produces its normal task_completed event.
  final targetSource = '--! wake_ms=-1\n${source(90, targetMarker)}';
  final resumedSource = source(20, resumedMarker);
  final input =
      'This is an explicitly authorized park/wakeup acceptance in a disposable '
      'project with no private data. Use only anywork Host MCP tools, not your '
      'own shell or private tools. Do not read files, credentials or the network. '
      'Discover exec with anywork_api first. Submit the first Lua source below '
      'exactly once using anywork_run_code(input=source, mode=detach, '
      'clientRequestId=$marker-target). Retain its exact returned id and cursor. '
      'Preserve the first source line --! wake_ms=-1 exactly: this official '
      'directive requests completion-only notifications, not a 30-second tick. '
      'Then call anywork_wait(mode=park, until=all, taskIds=[that exact id], '
      'cursor=the last received cursor). Do not poll, sleep in the model, start '
      'another task or use an observation timeout. This user explicitly requires '
      'you to end the current prompt and let the host resume it. If reason is '
      'parked, end this prompt normally immediately, with no completion claim '
      'and no final answer. Do not remain generating while the task runs. '
      'On every host continuation, query that same original exact Program with '
      'anywork_task(op=get, id=the original id). If it is still running, do not '
      're-submit it or start the second task: call anywork_wait(mode=park, '
      'until=all, taskIds=[the same original id], cursor=the latest Inbox cursor) '
      'again and end that prompt normally when parked. A nonterminal '
      'notification is not task completion. Once get reports succeeded, use '
      'anywork_task(op=read, id=the original id, cursor=0) and read further pages '
      'only when nextCursor is present. Read has its own output cursor and '
      'terminal flag; do not require a read page to carry a succeeded status. '
      'Keep task-output cursors separate from the Inbox cursor passed to wait '
      'and run_code. Confirm the original output contains $targetMarker. '
      'Only then submit the second Lua source exactly once with '
      'clientRequestId=$marker-resumed and default auto mode (not detach or '
      'park). This short task leaves a UI capture window. After it succeeds and '
      'prints $resumedMarker, reply with exactly $finalMarker and nothing else. '
      'That is the only final answer; do not repeat it earlier. If park was not '
      'armed, report the actual failure instead of pretending you waited.\n\n'
      'FIRST SOURCE:\n```lua\n$targetSource\n```\n\n'
      'SECOND SOURCE (only after host continuation):\n'
      '```lua\n$resumedSource\n```';
  evidence.addAll({
    'kind': 'agy-helium-park-only',
    'coverage':
        'one user prompt, real Helium, park, background directory, '
        'same-session host continuation and logical completion',
    'selectedModel': selected.value.value.value,
    'selectedModelName': selected.value.name,
    'selectedModelConfigId': selected.option.id.value,
    'targetDelaySeconds': 90,
    'resumedCaptureDelaySeconds': 20,
    'targetWakePolicy': 'official --! wake_ms=-1; completion-only',
    'finalMarker': finalMarker,
    'waitingStrategy': 'explicit user-requested park, not inferred timeout',
    'functionalResult': 'pending',
  });
  await record('helium-selected-before-first-input');
  await tester.enterText(
    find.descendant(
      of: find.byType(AcpStartComposerView),
      matching: find.byType(TextField),
    ),
    input,
  );
  // enterText publishes to the draft owner; the actual production button is
  // enabled by the next rendered view state, not by the editing event itself.
  await tester.pumpAndSettle();
  final start = find.byType(AcpStartComposerView);
  final submit = find.byKey(ValueKey(AcpViewKeyValues.startSubmit(project.id)));
  final conversation = find.byType(AcpComposerConnector);
  void checkSubmission() {
    final failure = client.drafts.attachments.state
        .newThread(project.id)
        .failure;
    if (failure != null) throw StateError('ACP first-submit failed: $failure');
    if (start.evaluate().length == 1) {
      final message = tester
          .widget<AcpStartComposerView>(start)
          .state
          .failureMessage;
      if (message != null) throw StateError('ACP composer failed: $message');
    }
    final state = client.acpSessions
        .conversationForThread(draftThreadId)
        ?.state;
    _recordPromptAdmission(evidence, state);
    if (state != null &&
        (state.error != null ||
            state.disconnected ||
            state.observationEnded ||
            state.observationGap != null)) {
      throw StateError('ACP first-submit owner failed: ${state.error}');
    }
  }

  await scene.until(() {
    checkSubmission();
    if (start.evaluate().length != 1 || submit.evaluate().length != 1) {
      return false;
    }
    final state = tester.widget<AcpStartComposerView>(start).state;
    return state.text == input &&
        state.canCreate &&
        !state.submitting &&
        !state.preparing &&
        tester.widget<IconButton>(submit).onPressed != null &&
        submit.hitTestable().evaluate().length == 1;
  }, 'the prepared first input renders an enabled production create button');
  await record('helium-first-submit-enabled');
  evidence['submitClickCount'] = 1;
  // Exactly one click. A missing/unknown receipt must never cause a retry.
  await tester.tap(submit);
  await record('helium-first-submit-clicked');
  await scene.until(
    () {
      checkSubmission();
      final state = client.acpSessions
          .conversationForThread(draftThreadId)
          ?.state;
      return state != null &&
          state.ready &&
          !state.openPending &&
          conversation.evaluate().length == 1 &&
          tester.widget<AcpComposerConnector>(conversation).threadId ==
              draftThreadId;
    },
    'the original draft publishes its ready production conversation page',
    timeout: const Duration(seconds: 90),
  );
  final owner = client.acpSessions.conversationForThread(draftThreadId)!;
  await scene.until(
    () {
      checkSubmission();
      return evidence['promptAccepted'] == true;
    },
    'the original user prompt has an observed run or receipt',
    timeout: const Duration(seconds: 90),
  );
  await record('helium-first-prompt-admitted');
  final target = owner.state.target!;
  final remoteSession = owner.state.remoteSessionId;
  final openedModel = owner.state.configOptions!.singleWhere(
    (option) => option.id == selected.option.id,
  );
  expect(
    (openedModel.kind as AcpSelectConfigView).currentValue,
    selected.value.value,
    reason: 'Formal session must confirm the selected Helium value',
  );
  evidence['confirmedModel'] =
      (openedModel.kind as AcpSelectConfigView).currentValue.value;
  final directory = client.threadDirectory.observeThread(draftThreadId);
  final activityHistory = <String>[];
  final directoryHistory = <String?>[];
  AcpRunIdView? origin;
  AcpRunIdView? pendingParkOrigin;
  AcpRunIdView? currentContinuation;
  String? originalTaskId;
  final parkedRuns = <AcpRunIdView>[];
  final continuationParents = <AcpRunIdView, AcpRunIdView>{};
  final completedRuns = <AcpRunIdView, AcpCompletedRunView>{};
  final programRuns = <String, AcpRunIdView>{};
  void snapshotRunChain() {
    evidence['continuationChain'] = [
      for (final entry in continuationParents.entries)
        {
          'instance': entry.key.instance.toString(),
          'parkedRun': entry.value.sequence.toString(),
          'continuationRun': entry.key.sequence.toString(),
          'parkedCompletionSequence': completedRuns[entry.value]
              ?.completionSequence
              .toString(),
        },
    ];
    evidence['programRuns'] = {
      for (final entry in programRuns.entries)
        entry.key: {
          'instance': entry.value.instance.toString(),
          'sequence': entry.value.sequence.toString(),
        },
    };
  }

  Object? observationFailure;
  var armed = false;
  var directoryParked = false;
  var background = false;
  var backgroundRunning = false;
  void inspectOwner(AcpConversationState state) {
    if (state.target != target ||
        state.remoteSessionId != remoteSession ||
        state.error != null ||
        state.observationGap != null ||
        state.disconnected ||
        state.observationEnded ||
        state.pendingPermissions.isNotEmpty) {
      observationFailure ??= StateError(
        'Park owner identity/observation failed',
      );
    }
    final activity = state.activity;
    if (activityHistory.isEmpty || activityHistory.last != activity.kind.name) {
      activityHistory.add(activity.kind.name);
    }
    if (state.lastCompleted case final completed?) {
      completedRuns[completed.run] = completed;
    }
    final parked = activity.parkedRun;
    if (activity.kind == AcpSessionActivityKind.parked && parked != null) {
      if (!parkedRuns.contains(parked)) {
        if (origin != null &&
            (parked != currentContinuation ||
                parked.instance != origin!.instance)) {
          observationFailure ??= StateError(
            'A parked run is not part of the original same-instance chain',
          );
        }
        armed = true;
        origin ??= parked;
        parkedRuns.add(parked);
        pendingParkOrigin = parked;
      }
    }
    final active = activity.promptRun;
    if (armed &&
        activity.kind == AcpSessionActivityKind.running &&
        active != null &&
        active != origin &&
        active != currentContinuation) {
      final parent = pendingParkOrigin;
      if (parent == null ||
          active.instance != parent.instance ||
          active.sequence != parent.sequence + BigInt.one ||
          state.lastCompleted?.run != parent) {
        observationFailure ??= StateError(
          'A new run has no exact completed parked predecessor',
        );
      } else {
        continuationParents[active] = parent;
        currentContinuation = active;
        pendingParkOrigin = null;
      }
    }
    // A Program is bound to the qualified run in which it first appears.
    // Later notifications/re-parks must not relabel an earlier task as new work.
    if (originalTaskId != null &&
        active != null &&
        state.activeRun == active &&
        activity.kind == AcpSessionActivityKind.running &&
        continuationParents.containsKey(active)) {
      for (final item in state.content.whereType<AcpConversationToolItem>()) {
        if (item.isHostExecution &&
            item.fields.name == 'anywork_run_code' &&
            item.toolCallId.value != originalTaskId) {
          programRuns.putIfAbsent(item.toolCallId.value, () => active);
        }
      }
    }
    if (armed &&
        pendingParkOrigin != null &&
        const {
          AcpSessionActivityKind.idle,
          AcpSessionActivityKind.completed,
          AcpSessionActivityKind.cancelled,
          AcpSessionActivityKind.failed,
        }.contains(activity.kind)) {
      observationFailure ??= StateError(
        'Logical task reported a false terminal state between park and resume',
      );
    }
  }

  void inspectDirectory() {
    final state = directory.state.value;
    if (state.error != null || state.closed) {
      observationFailure ??= StateError('Park directory observation failed');
    }
    final row = state.frame?.row;
    if (row == null) return;
    final value = row.acpActivity?.name;
    if (directoryHistory.isEmpty || directoryHistory.last != value) {
      directoryHistory.add(value);
    }
    if (background && row.acpActivity == AcpDirectoryActivity.running) {
      backgroundRunning = true;
    }
    directoryParked |= row.acpActivity == AcpDirectoryActivity.parked;
    if (directoryParked &&
        pendingParkOrigin != null &&
        row.acpActivity == null) {
      observationFailure ??= StateError('Parked directory lost activity');
    }
  }

  final ownerWatch = owner.source.watch(inspectOwner);
  final directoryWatch = directory.state.watch((_) => inspectDirectory());
  inspectOwner(owner.state);
  void check() {
    if (observationFailure case final failure?) throw failure;
    expect(client.drafts.composer(draftThreadId).state.error, isNull);
  }

  final sidebarRow = find.byKey(StudioDriverKeys.threadRow(draftThreadId));
  final sidebarWidget = find.byWidgetPredicate(
    (widget) =>
        widget is SidebarThreadRow && widget.row.threadId == draftThreadId,
  );
  final status = find.byType(AcpConnectionStatusView);
  // Freeze non-gating UI evidence now, but verify it only after all three
  // screenshots and logical completion. Never read the later UI as the past.
  final verifyCapturedUi = <void Function()>[];
  Future<void> capture(
    String name,
    AcpSessionStatusPhase phase,
    AcpDirectoryActivity? activity,
  ) async {
    await scene.until(() {
      check();
      return status.evaluate().length == 1 &&
          tester.widget<AcpConnectionStatusView>(status).state.phase == phase &&
          sidebarWidget.evaluate().length == 1 &&
          tester.widget<SidebarThreadRow>(sidebarWidget).row.acpActivity ==
              activity;
    }, 'same-screen sidebar and status bar agree at $name');
    await tester.ensureVisible(sidebarRow);
    expect(sidebarRow.hitTestable(), findsOneWidget);
    expect(
      find
          .byKey(ValueKey(AcpViewKeyValues.status(draftThreadId)))
          .hitTestable(),
      findsOneWidget,
    );
    if (phase == AcpSessionStatusPhase.parked) {
      final l10n = tester.element(status).l10n;
      final waitingTextCount = find
          .descendant(
            of: status,
            matching: find.text(l10n.acpStatusWaitingForWake),
          )
          .evaluate()
          .length;
      final hourglassCount = find
          .descendant(
            of: sidebarRow,
            matching: find.byIcon(Icons.hourglass_empty),
          )
          .evaluate()
          .length;
      verifyCapturedUi.add(() {
        expect(waitingTextCount, 1);
        expect(
          hourglassCount,
          1,
          reason: 'Parked work has a visible waiting indicator, not generation',
        );
      });
    }
    await scene.capture(name);
    final screenshots =
        evidence.putIfAbsent('screenshots', () => <String>[]) as List<String>;
    screenshots.add('$name.png');
    await record(name);
    check();
  }

  try {
    await scene.until(
      () {
        check();
        return armed &&
            origin != null &&
            owner.state.activeRun == null &&
            owner.state.lastCompleted?.run == origin &&
            directory.state.value.frame?.row?.acpActivity ==
                AcpDirectoryActivity.parked;
      },
      'physical prompt ended while logical work remains parked',
      timeout: const Duration(seconds: 120),
    );
    final originCompleted = owner.state.lastCompleted!;
    final parkedState = owner.state;
    await capture(
      'agy-helium-park-waiting',
      AcpSessionStatusPhase.parked,
      AcpDirectoryActivity.parked,
    );
    final info = await client.acpSessions.readAgentInfo(target);
    Iterable<AcpConversationToolItem> originalPrograms() =>
        owner.state.content.whereType<AcpConversationToolItem>().where(
          (item) =>
              item.isHostExecution && item.fields.name == 'anywork_run_code',
        );
    await scene.until(
      () {
        check();
        return originalPrograms().isNotEmpty;
      },
      'the canonical Host Program identity is available for the parked target',
    );
    // Identity is needed to follow the exact target. Detailed Host-log parsing
    // is not needed to navigate/capture, and must not abort the live run early.
    final originalTask = originalPrograms().single.toolCallId.value;
    originalTaskId = originalTask;
    evidence['originalTaskId'] = originalTask;
    await record('helium-parked-original-prompt-ended');

    // A real production UI navigation, not a refresh or a second raw observer.
    final newSession = find.byKey(
      StudioDriverKeys.projectNewSession(project.id),
    );
    await tester.ensureVisible(newSession);
    await scene.until(() {
      check();
      return newSession.evaluate().length == 1 &&
          tester.widget<IconButton>(newSession).onPressed != null &&
          newSession.hitTestable().evaluate().length == 1;
    }, 'the production new-session navigation control is enabled');
    await tester.tap(newSession);
    await scene.until(() {
      check();
      return client.selection.state.selectedThreadId == null &&
          status.evaluate().isEmpty &&
          sidebarWidget.evaluate().length == 1 &&
          !tester.widget<SidebarThreadRow>(sidebarWidget).selected &&
          tester.widget<SidebarThreadRow>(sidebarWidget).row.acpActivity ==
              AcpDirectoryActivity.parked;
    }, 'leave the conversation while its parked responsibility remains live');
    background = true;
    final backgroundState = owner.state;
    final backgroundRow = tester.widget<SidebarThreadRow>(sidebarWidget);
    late final AcpRunIdView completionRun;
    late final String resumedTaskId;
    await scene.until(
      () {
        check();
        final state = owner.state;
        final active = state.activeRun;
        if (active == null) return false;
        final secondPrograms = state.content
            .whereType<AcpConversationToolItem>()
            .where(
              (item) =>
                  item.isHostExecution &&
                  item.fields.name == 'anywork_run_code' &&
                  item.toolCallId.value != originalTask,
            )
            .toList();
        final matched =
            backgroundRunning &&
            active == currentContinuation &&
            state.activity.kind == AcpSessionActivityKind.running &&
            state.activity.promptRun == active &&
            continuationParents.containsKey(active) &&
            sidebarWidget.evaluate().length == 1 &&
            tester.widget<SidebarThreadRow>(sidebarWidget).row.acpActivity ==
                AcpDirectoryActivity.running &&
            state.content.whereType<AcpConversationToolItem>().any(
              (item) =>
                  item.isHostExecution &&
                  item.toolCallId.value == originalTask &&
                  item.fields.status == AcpToolCallStatusView.completed,
            ) &&
            secondPrograms.length == 1 &&
            secondPrograms.single.fields.status ==
                AcpToolCallStatusView.inProgress &&
            programRuns[secondPrograms.single.toolCallId.value] == active;
        if (!matched) return false;
        // Bind only after the exact original task succeeded and the sole
        // second Program is executing in this qualified continuation.
        completionRun = active;
        resumedTaskId = secondPrograms.single.toolCallId.value;
        evidence['selectedContinuationRun'] = {
          'instance': completionRun.instance.toString(),
          'sequence': completionRun.sequence.toString(),
        };
        evidence['resumedTaskId'] = resumedTaskId;
        return true;
      },
      'the background directory updates to the host continuation without refresh',
      // Includes the remainder of the bounded 90-second target and live model.
      timeout: const Duration(seconds: 180),
    );
    // The canonical Host Program projection maps only Succeeded to Completed.
    // It gates this window on the exact target's reliable settlement, without
    // requiring a trace parser or another model request before the screenshot.
    final resumedState = owner.state;
    await tester.ensureVisible(sidebarRow);
    expect(sidebarRow.hitTestable(), findsOneWidget);
    await tester.tap(sidebarRow);
    await capture(
      'agy-helium-park-resumed',
      AcpSessionStatusPhase.running,
      AcpDirectoryActivity.running,
    );
    final reattachedState = owner.state;
    await record('helium-resumed-after-background-list-update');
    await scene.until(
      () {
        check();
        return owner.state.lastCompleted?.run == completionRun &&
            owner.state.activeRun == null &&
            owner.state.activity.kind == AcpSessionActivityKind.completed;
      },
      'host continuation finishes the logical user task',
      timeout: const Duration(seconds: 120),
    );
    final completed = owner.state.lastCompleted!;
    await capture(
      'agy-helium-park-completed',
      AcpSessionStatusPhase.completed,
      null,
    );

    // All three pictures and the final state now exist. Audit every retained
    // assertion against its original immutable sample, including Host evidence.
    for (final verify in verifyCapturedUi) {
      verify();
    }
    expect(originCompleted.localStop, isNull);
    expect(
      parkedState.content
          .whereType<AcpConversationMessageItem>()
          .where((item) => item.kind == AcpConversationMessageKind.assistant)
          .any((item) => _replyText(item).contains(finalMarker)),
      isFalse,
      reason: 'The unique final answer must not precede host continuation',
    );
    expect(
      originCompleted.result,
      isA<AcpSuccessView<AcpPromptResponseView>>().having(
        (result) => result.value.stopReason,
        'original prompt ended normally',
        AcpStopReasonView.endTurn,
      ),
    );
    expect(parkedState.activity.parkedRun, origin);
    expect(parkedState.activity.promptRun, isNull);
    expect(parkedState.activity.stoppableRun, origin);
    expect(info.activity.kind, AcpSessionActivityKind.parked);
    expect(info.activity.parkedRun, origin);
    expect(backgroundState.activity.kind, AcpSessionActivityKind.parked);
    expect(backgroundRow.selected, isFalse);
    expect(backgroundRow.row.acpActivity, AcpDirectoryActivity.parked);
    expect(completionRun, isNot(origin));
    expect(completionRun.instance, origin!.instance);
    expect(continuationParents[completionRun], isNotNull);
    expect(resumedState.lastCompleted!.run, continuationParents[completionRun]);
    expect(resumedState.activity.stoppableRun, completionRun);
    expect(reattachedState.target, target);
    expect(reattachedState.remoteSessionId, remoteSession);
    expect(parkedRuns, isNotEmpty);
    expect(parkedRuns.first, origin);
    expect(continuationParents, hasLength(parkedRuns.length));
    expect(continuationParents.keys.last, completionRun);
    expect(programRuns[resumedTaskId], completionRun);
    for (final parkedRun in parkedRuns) {
      expect(parkedRun.instance, origin!.instance);
      final parentCompletion = completedRuns[parkedRun];
      expect(parentCompletion, isNotNull);
      expect(parentCompletion!.localStop, isNull);
      expect(
        parentCompletion.result,
        isA<AcpSuccessView<AcpPromptResponseView>>().having(
          (result) => result.value.stopReason,
          'every parked predecessor ended normally',
          AcpStopReasonView.endTurn,
        ),
      );
      final next = continuationParents.entries
          .singleWhere((entry) => entry.value == parkedRun)
          .key;
      expect(next.instance, parkedRun.instance);
      expect(next.sequence, parkedRun.sequence + BigInt.one);
    }
    expect(
      completed.completionSequence,
      originCompleted.completionSequence +
          BigInt.from(continuationParents.length),
    );
    expect(completed.localStop, isNull);
    expect(
      completed.result,
      isA<AcpSuccessView<AcpPromptResponseView>>().having(
        (result) => result.value.stopReason,
        'continuation ended normally',
        AcpStopReasonView.endTurn,
      ),
    );
    expect(owner.state.activity.stoppableRun, isNull);
    expect(
      owner.state.content.whereType<AcpConversationMessageItem>().where(
        (item) => item.kind == AcpConversationMessageKind.user,
      ),
      hasLength(1),
      reason: 'Host continuation must not add a fabricated user message',
    );
    final replies = [
      for (final item
          in owner.state.content.whereType<AcpConversationMessageItem>())
        if (item.kind == AcpConversationMessageKind.assistant) _replyText(item),
    ];
    expect(
      replies.where((reply) => reply.trim() == finalMarker),
      hasLength(1),
      reason: 'Only one exact final answer, after the host continuation',
    );
    expect(replies.where((reply) => reply.contains(finalMarker)), hasLength(1));
    // Assistant entries have no run receipt in the Client model. Correlate by
    // the observed continuation completion and absence of this answer at park,
    // not by the user-only AcpConversationMessageItem.run field.
    final hostLog = AgyHostEvidenceLog(
      home: home,
      guiPid: pid,
      rootCaller: target.agentId,
    );
    final calls = await hostLog.observePrograms(
      target.agentId,
      (calls) =>
          calls.any(
            (call) =>
                call.toolId == 'anywork_task' &&
                call.arguments['operation'] == 'get' &&
                call.data?['id'] == originalTask &&
                call.data?['status'] == 'succeeded',
          ) &&
          calls.any(
            (call) =>
                call.toolId == 'anywork_task' &&
                call.arguments['operation'] == 'read' &&
                call.data?['id'] == originalTask &&
                call.data?['terminal'] == true,
          ) &&
          calls
              .where(
                (call) =>
                    call.toolId == 'anywork_run_code' &&
                    call.data?['status'] == 'succeeded',
              )
              .isNotEmpty,
    );
    final detached = calls.singleWhere(
      (call) =>
          call.toolId == 'anywork_run_code' &&
          call.arguments['mode'] == 'detach',
    );
    expect(detached.data['id'], originalTask);
    expect(detached.data['reason'], 'detached');
    final waits = calls.where((call) => call.toolId == 'anywork_wait').toList();
    expect(
      waits,
      hasLength(parkedRuns.length),
      reason: 'One explicit parked wait for every observed parked run',
    );
    for (final parked in waits) {
      expect(parked.data?['reason'], 'parked');
      expect(parked.arguments['mode'], 'park');
      expect(parked.arguments['until'], 'all');
      expect(parked.arguments['taskTargetCount'], 1);
      // Omitted runRefs and an explicit [] both mean no run targets.
      expect(parked.arguments['runTargetCount'], anyOf(isNull, 0));
      expect(parked.arguments['timeoutMs'], isNull);
      expect(parked.arguments['hasCursor'], isTrue);
    }
    final programs = calls
        .where((call) => call.toolId == 'anywork_run_code')
        .toList();
    expect(
      programs,
      hasLength(2),
      reason: 'One detached target and one short resumed capture task',
    );
    final resumedProgram = programs.singleWhere(
      (call) => call.data?['id'] == resumedTaskId,
    );
    expect(resumedTaskId, isNot(originalTask));
    expect(resumedProgram.arguments['mode'], anyOf(isNull, 'auto'));
    expect(resumedProgram.data['status'], 'succeeded');
    expect(resumedProgram.data['hasOriginalResult'], isTrue);
    final original = owner.state.content
        .whereType<AcpConversationToolItem>()
        .singleWhere(
          (item) =>
              item.isHostExecution && item.toolCallId.value == originalTask,
        );
    final resumed = owner.state.content
        .whereType<AcpConversationToolItem>()
        .singleWhere(
          (item) =>
              item.isHostExecution &&
              item.toolCallId.value == resumedProgram.data['id'],
        );
    expect(original.fields.status, AcpToolCallStatusView.completed);
    expect(resumed.fields.status, AcpToolCallStatusView.completed);
    expect(
      (original.fields.rawInput as AcpJsonString).value
          .split('\n')
          .first
          .trim(),
      '--! wake_ms=-1',
      reason:
          'The accepted original Program must preserve completion-only timing',
    );
    expect(
      (original.fields.rawOutput as AcpJsonString).value,
      contains(targetMarker),
    );
    expect(
      (resumed.fields.rawOutput as AcpJsonString).value,
      contains(resumedMarker),
    );
    snapshotRunChain();
    evidence.addAll({
      'originalTaskId': originalTask,
      'originRun': origin!.sequence.toString(),
      'continuationRun': completionRun.sequence.toString(),
      'sameRuntimeInstance': origin!.instance == completionRun.instance,
      'backgroundDirectoryUpdated': backgroundRunning,
      'functionalResult': 'passed',
      'activityHistory': activityHistory,
      'directoryActivityHistory': directoryHistory,
      'hostPrograms': calls.map((call) => call.diagnostic()).toList(),
      'screenshots': [
        'agy-helium-park-waiting.png',
        'agy-helium-park-resumed.png',
        'agy-helium-park-completed.png',
      ],
    });
    await closeHarness();
    evidence['shutdown'] = 'completed';
    evidence['verdict'] = 'passed';
    await record('helium-park-acceptance-complete');
  } finally {
    evidence['activityHistory'] = activityHistory;
    evidence['directoryActivityHistory'] = directoryHistory;
    snapshotRunChain();
    ownerWatch.cancel();
    directoryWatch.cancel();
    await directory.release();
  }
}
