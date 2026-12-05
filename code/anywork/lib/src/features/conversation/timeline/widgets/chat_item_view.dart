import 'dart:async';
import 'dart:convert';
import 'dart:developer' as developer;

import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_code_block.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../connectors/plan_history_connector.dart';
import '../connectors/timeline_feed_body_connector.dart';
import '../state/chat_item_presentation.dart';
import '../state/chat_payload_reading.dart';
import '../state/timeline_display_unit.dart';
import '../state/timeline_outcome_presentation.dart';
import '../tools/tool_item_registry.dart';
import '../tools/tool_item_view.dart';
import '../views/plan_receipt_view.dart';
import '../views/question_receipt_view.dart';
import 'timeline_content_range_view.dart';
import 'content_layout_witness.dart';
import 'timeline_activity_row.dart';
import '../../../../shared/studio_markdown.dart';
import 'timeline_outcome_card.dart';
import 'timeline_reasoning_view.dart';
import 'timeline_display_unit_view.dart';

/// Renders one admitted item or display unit. Grouping belongs to the sole
/// presentation owner; this view owns only disclosure and decoded presentation.
class ChatItemView extends StatefulWidget {
  const ChatItemView({
    super.key,
    required this.item,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.monotonicMicros,
    this.onContentLayout,
    this.onCurrentContentLayout,
    this.onCurrentContentUnmounted,
    this.isDisplayActive,
    this.groupMembersBuilder,
    this.onExpansionChanged,
    this.initiallyExpanded = false,
    this.promptBubble = false,
  });
  final ChatItemPresentation item;
  final Widget Function(String id, String text)? bodyBuilder;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;
  final int Function()? monotonicMicros;
  final void Function(String itemId, int layoutCompletedMicros)?
  onContentLayout;
  final void Function(String itemId, int layoutCompletedMicros)?
  onCurrentContentLayout;
  final void Function(String itemId)? onCurrentContentUnmounted;
  final bool Function()? isDisplayActive;
  final Widget Function(TimelineDisplayUnit unit)? groupMembersBuilder;
  final ValueChanged<bool>? onExpansionChanged;
  final bool initiallyExpanded;
  final bool promptBubble;
  @override
  State<ChatItemView> createState() => _ChatItemViewState();
}

class _ChatItemViewState extends State<ChatItemView> {
  ChatItemPresentation get item => widget.item;

  Iterable<ChatBodyPresentation> get _textBodies => widget.promptBubble
      ? item.bodies.where((body) => body.key == 'body')
      : item.bodies;

  @override
  Widget build(BuildContext context) {
    final content = _buildContent(context);
    return widget.promptBubble ? content : _withParentLabel(content);
  }

  Widget _withParentLabel(Widget content) {
    if (item.authorId != 'parentAgent') return content;
    // Identity is independent of payload availability. Keep the same read
    // widgets below it when metadata or body ranges have not arrived yet.
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          context.l10n.timelineParentAgent,
          key: StudioDriverKeys.parentAgentLabel(item.id),
          style: context.text.bodySmall,
        ),
        content,
      ],
    );
  }

  Widget _promptBubble(Widget content) {
    if (!widget.promptBubble) return content;
    return DecoratedBox(
      key: ValueKey('timeline-prompt-bubble:${item.id}'),
      decoration: BoxDecoration(
        color: context.colors.surfaceContainerLow,
        borderRadius: const BorderRadiusDirectional.only(
          topStart: Radius.circular(16),
          topEnd: Radius.circular(16),
          bottomStart: Radius.circular(16),
          bottomEnd: Radius.circular(4),
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
        child: _withParentLabel(content),
      ),
    );
  }

  Widget _buildContent(BuildContext context) {
    if (item.isKnownEmptyText) return const SizedBox.shrink();
    if (item.type == 'text' &&
        item.finalTurnDelivery &&
        item.compatibility == ChatItemCompatibility.current &&
        item.modelRecovery == null &&
        item.bodies.every((body) => body.byteLength == 0)) {
      return const Text('该输出的最终内容为空');
    }
    final unit = item.displayUnit;
    if (unit != null && item.type == 'displayUnit') {
      return KeyedSubtree(
        key: ValueKey('chat-item:${unit.id}'),
        child: TimelineDisplayUnitView(
          key: ValueKey(unit.id),
          unit: unit,
          childBuilder: (_) =>
              widget.groupMembersBuilder?.call(unit) ?? const Text('成员读取尚未就绪'),
        ),
      );
    }
    developer.Timeline.instantSync(
      'conversation.row.build',
      arguments: {'itemId': item.id},
    );
    if (item.compatibility != ChatItemCompatibility.current) {
      return _promptBubble(
        _unavailable(
          item.compatibility == ChatItemCompatibility.unknown
              ? '未知内容格式'
              : '内容格式错误',
          item.diagnostic,
        ),
      );
    }
    if (item.eventContent case ReferencedEventContent(:final reference)
        when item.type == 'tool') {
      if (reference.byteLength <= timelineEventDataBudget &&
          (item.presentationContract == null ||
              timelineToolItemRegistry.lookupExact(item.presentationContract) !=
                  null)) {
        return TimelineVisibleRead<Object?>(
          key: ValueKey(reference),
          read: (feed, current) =>
              feed.readEventData(reference, isCurrent: current),
          builder: (data) => ChatItemView(
            item: item.withResolvedData(data),
            bodyBuilder: widget.bodyBuilder,
            attachmentBuilder: widget.attachmentBuilder,
          ),
        );
      }
      final window = TimelineFeedBodyConnector(
        itemId: item.id,
        reference: reference,
        label: item.publicToolName ?? context.l10n.timelineMemberData,
        witness: (_, child) => child,
      );
      return item.presentsFiles
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [_media(), window],
            )
          : window;
    }
    Widget content;
    try {
      content = _content(context);
      if (item.type != 'text') content = _promptBubble(content);
    } on FormatException catch (error) {
      content = _promptBubble(_unavailable('内容格式错误', error.message));
    }
    return Material(
      key: ValueKey('chat-item:${item.id}'),
      type: MaterialType.transparency,
      child: content,
    );
  }

  Widget _content(BuildContext context) => switch (item.type) {
    'text' => _text(),
    'thinking' => _thinking(context),
    'tool' => item.presentsFiles ? _media() : _tool(context),
    'turn' => _turn(context),
    'plan' => _plan(context),
    'skill' => _record(
      Icons.auto_awesome_outlined,
      chatString(
        chatObject(item.data['activation'], 'skill.activation')['name'],
        'skill.activation.name',
      ),
      item.data,
    ),
    'file' => _record(
      Icons.description_outlined,
      chatString(item.data['path'], 'file.path'),
      item.data,
    ),
    'agent' => _agent(context),
    'inference' => _inference(context),
    'contextCompaction' => TimelineActivityRow(
      icon: Icons.compress_outlined,
      label: context.l10n.timelineContextCompacted,
      expandable: false,
    ),
    'connection' => _connection(context),
    'raw' => _raw(context),
    _ => _unavailable('未知内容类别：${item.type}', null),
  };

  Widget _connection(BuildContext context) {
    final l10n = context.l10n;
    final state = item.data['state'] as String?;
    final scope = item.data['scope'] as String?;
    final disconnected = state == 'disconnected';
    final recoverable = item.data['recoverable'] as bool? ?? true;
    final label = switch ((scope, disconnected)) {
      ('model', true) => l10n.timelineConnectionModelDisconnected,
      ('model', false) => l10n.timelineConnectionModelReconnected,
      ('ssh', true) => l10n.timelineConnectionSshDisconnected,
      ('ssh', false) => l10n.timelineConnectionSshReconnected,
      (_, true) => l10n.timelineConnectionGenericDisconnected,
      (_, false) => l10n.timelineConnectionGenericReconnected,
    };
    final target = item.data['target'] as String?;
    final transport = item.data['transport'] as String?;
    final attempt = item.data['attempt'];
    final maxAttempts = item.data['maxAttempts'];
    final reason = item.data['reason'] as String?;
    final metaParts = <String>[
      if (target != null && target.isNotEmpty) target,
      if (transport != null && transport.isNotEmpty) transport,
      if (attempt is int && maxAttempts is int && maxAttempts > 0)
        '$attempt/$maxAttempts',
      if (disconnected && reason != null && reason.isNotEmpty) reason,
    ];
    return TimelineActivityRow(
      icon: disconnected ? Icons.link_off_outlined : Icons.link_outlined,
      label: label,
      meta: metaParts.isEmpty ? null : metaParts.join(' · '),
      isIssue: disconnected && !recoverable,
      expandable: false,
    );
  }

  Widget _text() => _textLayout(
    _textBodies.toList(growable: false),
    (body, frame) => _body(
      body,
      disclosed: true,
      showCopy: _showTextCopy(frame),
      frameBody: frame,
    ),
    leading: switch (item.modelRecovery) {
      final recovery? => TimelineModelRecoveryStatus(notice: recovery),
      null => null,
    },
    trailing: _media(),
  );

  /// An input's single Body owns its footer. Frame the content and attachments
  /// together, allowing the same reader to lay out its actions below the frame.
  Widget _textLayout<T>(
    List<T> bodies,
    Widget Function(T body, Widget Function(Widget)? frame) buildBody, {
    Widget? leading,
    Widget? trailing,
  }) {
    Widget column(List<Widget> children) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [?leading, ...children, ?trailing],
    );
    if (widget.promptBubble && bodies.length == 1) {
      return buildBody(bodies.single, (body) => _promptBubble(column([body])));
    }
    return _promptBubble(
      column([for (final body in bodies) buildBody(body, null)]),
    );
  }

  bool _showTextCopy(Widget Function(Widget)? frame) =>
      item.showsTextCopy && (!widget.promptBubble || frame != null);

  Widget _thinking(BuildContext context) {
    final outcome = item.data['outcome'];
    final state = outcome is Map<String, Object?> ? outcome['kind'] : null;
    final outcomeSummary = parseTimelineOutcome(outcome);
    final nonemptyBodies = item.bodies.where(
      (body) =>
          body.byteLength > 0 &&
          (body.text?.trim().isNotEmpty ?? body.hasReference),
    );
    final summaries = nonemptyBodies
        .where((body) => body.key.startsWith('part.summaryText.'))
        .toList();
    final bodies = nonemptyBodies
        .where((body) => !body.key.startsWith('part.summaryText.'))
        .toList();
    final inlineSummary = summaries.every((body) => body.hasInline);
    final summary = inlineSummary
        ? summaries.map((body) => body.text!).join(' ')
        : null;
    final isIssue = state == 'failed' || state == 'budgetLimited';
    return TimelineReasoningView(
      summary: summary,
      summaryBuilder: inlineSummary
          ? null
          : (fallback) => Row(
              mainAxisSize: MainAxisSize.min,
              spacing: 4,
              children: [
                for (final body in summaries)
                  Flexible(child: _reasoningSummary(body, fallback)),
              ],
            ),
      startedAt: item.data['startedAt'] as int?,
      finishedAt: item.data['finishedAt'] as int?,
      outcome: state is String ? state : null,
      diagnostic: outcomeSummary.plainDiagnostic,
      initiallyExpanded: widget.initiallyExpanded,
      onExpansionChanged: widget.onExpansionChanged,
      body: bodies.isEmpty
          ? null
          : Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                for (final body in bodies)
                  _body(body, disclosed: true, showCopy: false),
                TimelineOutcomeNotice(
                  summary: outcomeSummary,
                  isIssue: isIssue,
                ),
              ],
            ),
    );
  }

  Widget _reasoningSummary(ChatBodyPresentation body, String fallback) {
    if (body.text case final text?) {
      return TimelineReasoningSummary(text: text);
    }
    if (body.feedReference case final reference?) {
      return TimelineFeedBodyConnector(
        itemId: item.id,
        reference: reference,
        label: fallback,
        disclosed: true,
        showCopy: false,
        witness: (text, _) => TimelineReasoningSummary(text: text),
      );
    }
    return TimelineReasoningSummary(text: fallback);
  }

  Widget _tool(BuildContext context, {String? arguments}) {
    final input = item.data['userInput'];
    if (input != null) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _questionReceipt(context, chatObject(input, 'userInput')),
          _media(),
        ],
      );
    }
    final argumentBody = item.body('tool.arguments');
    if (argumentBody?.feedReference case final reference?
        when arguments == null &&
            item.data['execution'] == null &&
            argumentBody!.hasInline == false &&
            reference.byteLength <= 64 * 1024) {
      return TimelineFeedBodyConnector(
        itemId: item.id,
        reference: reference,
        label: context.l10n.timelineToolArguments,
        disclosed: true,
        witness: (_, child) => child,
        bodyBuilder: (text) => utf8.encode(text).length == reference.byteLength
            ? _tool(context, arguments: text)
            : _unavailable(
                context.l10n.timelineToolArgumentsIncompleteTitle,
                context.l10n.timelineToolArgumentsIncompleteDetail,
              ),
      );
    }
    final reading = arguments == null
        ? item.toolCard
        : readToolCard(item, arguments: arguments);
    final Widget card;
    if (reading is DecodedToolCard) {
      final tool = reading.value;
      final adapter = timelineToolItemRegistry.resolveForPresentation(tool);
      final outputReference = item.body('tool.result')?.feedReference;
      final feedContents = item.bodies.where(
        (body) =>
            body.feedReference != null &&
            !body.hasInline &&
            switch (body.key) {
              'tool.arguments' =>
                tool.argumentsReference != null ||
                    adapter.bodyPolicy.readsArgumentsWindow,
              'tool.result' => adapter.readsOutput(
                tool.statusString,
                output: tool.output,
                toolData: tool.toolData,
              ),
              'tool.output-artifacts' => adapter.readsToolData,
              _ => false,
            },
      );
      card = TimelineToolItemView(
        item: tool,
        initiallyExpanded: widget.initiallyExpanded,
        onExpansionChanged: widget.onExpansionChanged,
        markdownBuilder: widget.bodyBuilder,
        additionalContentBuilder: item.attachments.isEmpty
            ? null
            : (_) => _media(),
        declaredContentIdentity: feedContents.isEmpty
            ? null
            : (
                tool.argumentsReference,
                outputReference,
                item.body('tool.output-artifacts')?.feedReference,
                true,
              ),
        declaredContentBuilder: feedContents.isEmpty
            ? null
            : (onOutputRead, onToolDataRead, acceptance) => [
                for (final body in feedContents)
                  TimelineToolOutputWindow(
                    key: ValueKey('${item.id}:${body.key}'),
                    item: tool,
                    bodyKey: body.key,
                    child: TimelineBodyReadIntent(
                      scrollable: true,
                      onRead: switch (body.key) {
                        'tool.result' => onOutputRead,
                        'tool.output-artifacts' => (window) => onToolDataRead(
                          body.key,
                          body.byteLength,
                          window,
                        ),
                        _ => null,
                      },
                      bodyBuilder: body.key == 'tool.output-artifacts'
                          ? (_) => const SizedBox.shrink()
                          : (text) => timelineToolWindowBody(
                              context,
                              tool,
                              text,
                              input: body.key == 'tool.arguments',
                              markdownBuilder: widget.bodyBuilder,
                              acceptance: acceptance,
                            ),
                      child: _body(body, disclosed: true),
                    ),
                  ),
              ],
      );
    } else {
      final unavailable = reading as UnavailableToolCard;
      final invocation = item.data['invocation'];
      final name =
          invocation is Map<String, Object?> && invocation['name'] is String
          ? invocation['name'] as String
          : context.l10n.timelineToolCallFallback;
      final label = switch (unavailable.kind) {
        ToolCardUnavailableKind.malformed =>
          context.l10n.timelineToolMalformedLabel(name),
        ToolCardUnavailableKind.deferred =>
          context.l10n.timelineToolDeferredLabel(name),
      };
      final detail = switch (unavailable.kind) {
        ToolCardUnavailableKind.deferred =>
          context.l10n.timelineToolDeferredReason,
        ToolCardUnavailableKind.malformed =>
          unavailable.detail != null
              ? context.l10n.timelineToolParseFailed(unavailable.detail!)
              : unavailable.reason,
      };
      card = _unavailable(label, detail);
    }
    return card;
  }

  Widget _turn(BuildContext context) {
    final outcome = chatObject(item.data['outcome'], 'turn.outcome');
    final state = chatString(outcome['kind'], 'turn.outcome.kind');
    final summary = parseTimelineOutcome(outcome);
    if (state == 'failed') {
      return TimelineErrorCard.failure(
        itemId: item.id,
        summary: summary,
        rawRecord: _rawRecord(),
      );
    }
    if (state == 'budgetLimited') {
      return TimelineErrorCard.budgetLimited(
        itemId: item.id,
        summary: summary,
        rawRecord: _rawRecord(),
      );
    }
    final title = switch (state) {
      'completed' => context.l10n.timelineTurnCompleted,
      'cancelled' || 'interrupted' => localizedTurnCancellationCause(
        context,
        summary.cancellation?.causeKind,
        targetTurnId: summary.cancellation?.targetTurnId,
      ),
      _ => context.l10n.timelineTurnOutcomeFallback(state),
    };
    return _disclosure(
      state == 'cancelled' || state == 'interrupted'
          ? Icons.stop_circle_outlined
          : Icons.account_tree_outlined,
      title,
      [TimelineOutcomeNotice(summary: summary), _rawRecord()],
    );
  }

  Widget _plan(BuildContext context) {
    final l10n = context.l10n;
    final decision = PlanReceiptDecision.fromWire(
      chatString(item.data['decision'], 'plan.decision'),
    );
    final (statusLabel, icon, tone) = decision.presentation(context);
    final history = PlanHistoryScope.maybeOf(context);
    final reader = TimelineFeedContent.of(context)?.bodyReader;
    ChatBodyPresentation? readableBody(String key) {
      final body = item.body(key);
      if (body == null || body.byteLength == 0) return null;
      return body.hasInline || (reader != null && body.hasReference)
          ? body
          : null;
    }

    final document = readableBody('plan.document');
    final feedback = readableBody('plan.feedback');
    final title =
        extractPlanDocumentTitle(document?.text) ??
        l10n.interactionPlanDetailsTitle;
    return PlanReceiptView(
      key: StudioDriverKeys.timelinePlanReceipt(item.id),
      title: title,
      statusLabel: statusLabel,
      icon: icon,
      tone: tone,
      isOpen: history?.openItemId == item.id,
      onOpen: history == null || (document == null && feedback == null)
          ? null
          : () {
              if (widget.isDisplayActive?.call() == false) return;
              history.onOpen(
                PlanHistoryRequest(
                  itemId: item.id,
                  decision: decision,
                  document: document,
                  feedback: feedback,
                  reader: reader,
                ),
              );
            },
    );
  }

  Widget _questionReceipt(BuildContext context, Map<String, Object?> input) {
    final state = chatObject(input['state'], 'userInput.state');
    final questions = input['questions'];
    if (questions is! List) throw const FormatException('questions 必须是数组');
    final answers = state['answers'] is List
        ? state['answers'] as List
        : const [];
    final statusKind = state['kind'] is String
        ? state['kind'] as String
        : 'resolved';

    final catalog = item.contentCatalog;
    final validated = <({int optionCount, int answerCount, bool hasAnswer})>[];
    for (var index = 0; index < questions.length; index++) {
      final question = chatObject(questions[index], 'question');
      final id = chatString(question['id'], 'question.id');
      final answer = answers
          .whereType<Map<String, Object?>>()
          .where((value) => value['questionId'] == id)
          .firstOrNull;
      // The producer uses null for an absent option list, distinct from an
      // explicitly empty list. Neither has option bodies to display.
      final optionCount = question['optionCount'] == null
          ? 0
          : chatInteger(question['optionCount'], 'question.optionCount');
      final answerCount = answer == null
          ? 0
          : chatInteger(answer['answerCount'], 'answer.answerCount');
      if (optionCount < 0 || answerCount < 0) {
        throw const FormatException('问题选项和回答数量不能为负数');
      }
      // Every declared option/answer has a body entry, including empty text.
      // Reject impossible counts before constructing widgets from metadata.
      if (catalog == null &&
          (optionCount > item.bodies.length ||
              answerCount > item.bodies.length)) {
        throw const FormatException('问题选项和回答数量超出正文清单');
      }
      validated.add((
        optionCount: optionCount,
        answerCount: answerCount,
        hasAnswer: answer != null,
      ));
    }

    final receiptItem = item;
    bool Function() current(BuildContext context) {
      final group = TimelineGroupBodyIntent.of(context);
      final generation = group?.bodyGeneration;
      return () =>
          context.mounted &&
          identical(item, receiptItem) &&
          (widget.isDisplayActive?.call() ?? true) &&
          (group == null ||
              (group.bodyActive &&
                  identical(group.bodyGeneration, generation)));
    }

    Future<List<ChatBodyPresentation>> readFields(
      TimelineFeedContent? feed,
      int index,
      bool Function() isCurrent,
    ) async {
      if (catalog == null) return receiptItem.bodies;
      final read = feed?.readEventContents;
      if (read == null) {
        throw StateError('Question contents reader unavailable');
      }
      final question = validated[index];
      final prefix = 'tool.user-input.question.$index';
      Iterable<String> names() sync* {
        yield '$prefix.header';
        yield '$prefix.body';
        for (var i = 0; i < question.optionCount; i++) {
          yield '$prefix.option.$i.label';
          yield '$prefix.option.$i.description';
        }
        for (var i = 0; i < question.answerCount; i++) {
          yield 'tool.user-input.answer.$index.$i';
        }
      }

      final fields = <ChatBodyPresentation>[];
      final requested = <String>[];
      Future<void> load() async {
        if (!isCurrent()) throw StateError('Question contents read retired');
        final page = await read(catalog, keys: List.of(requested));
        if (!isCurrent()) throw StateError('Question contents read retired');
        final byKey = {
          for (final body in page.contents)
            body.logicalKey ?? body.bodyKey: body,
        };
        for (final name in requested) {
          final body = byKey[name];
          if (body == null) throw StateError('Question body missing: $name');
          fields.add(ChatBodyPresentation.fromReference(body));
        }
        requested.clear();
      }

      for (final name in names()) {
        requested.add(name);
        if (requested.length == 8) await load();
      }
      if (requested.isNotEmpty) await load();
      return fields;
    }

    TimelineQuestionReceiptEntry questionEntry(
      BuildContext context,
      int index,
      List<ChatBodyPresentation> fields,
      TimelineFeedContent? feed,
      bool Function() isCurrent,
    ) {
      final (:optionCount, :answerCount, :hasAnswer) = validated[index];
      final byKey = {for (final body in fields) body.key: body};
      Iterable<ChatBodyPresentation> field(String key) sync* {
        if (byKey[key] case final body?) yield body;
      }

      Widget render(ChatBodyPresentation body) => _body(body, disclosed: true);
      final prefix = 'tool.user-input.question.$index';
      final headers = field('$prefix.header').toList();
      final bodies = field('$prefix.body').toList();
      final options = [
        for (var i = 0; i < optionCount; i++)
          for (final label in field('$prefix.option.$i.label'))
            (
              label: label,
              description: field('$prefix.option.$i.description')
                  .where((body) => body.byteLength > 0)
                  .firstOrNull,
            ),
      ];
      final answers = [
        for (var i = 0; i < answerCount; i++)
          ...field('tool.user-input.answer.$index.$i'),
      ];
      final showNoAnswer =
          hasAnswer && answerCount == 0 && statusKind != 'cancelled';
      final l10n = context.l10n;
      Future<String> read(ChatBodyPresentation body) async {
        if (!isCurrent()) return '';
        if (body.hasInline) return body.text!;
        final reference = body.feedReference;
        if (reference == null) return '';
        if (feed == null || !feed.isActive()) {
          throw StateError('Question receipt body is unavailable');
        }
        return (await feed.readCompleteText(reference, isCurrent: isCurrent)) ??
            '';
      }

      return TimelineQuestionReceiptEntry(
        headers: headers.map(render).toList(),
        bodies: bodies.map(render).toList(),
        options: [
          for (final option in options)
            TimelineQuestionOptionEntry(
              label: render(option.label),
              description: option.description == null
                  ? null
                  : render(option.description!),
            ),
        ],
        answers: answers.map(render).toList(),
        showNoAnswer: showNoAnswer,
        copyText: () async {
          try {
            final prompts = [
              for (final body in [...headers, ...bodies]) await read(body),
            ];
            final choices = <String>[];
            for (final option in options) {
              final parts = [
                await read(option.label),
                if (option.description case final description?)
                  await read(description),
              ].where((text) => text.trim().isNotEmpty);
              if (parts.isNotEmpty) choices.add('- ${parts.join(' — ')}');
            }
            final responses = [
              for (final body in answers) await read(body),
              if (showNoAnswer) l10n.timelineUserInputNoAnswer,
            ].where((text) => text.trim().isNotEmpty).toList();
            if (!isCurrent() || (feed != null && !feed.isActive())) {
              return null;
            }
            return [
              ...prompts.where((text) => text.trim().isNotEmpty),
              if (choices.isNotEmpty) ...[
                l10n.timelineUserInputOptions,
                ...choices,
              ],
              if (responses.isNotEmpty) ...[
                l10n.timelineUserInputYourAnswer,
                for (final response in responses) '- $response',
              ],
            ].join('\n');
          } catch (_) {
            if (context.mounted && isCurrent()) {
              ScaffoldMessenger.maybeOf(context)?.showSnackBar(
                SnackBar(content: Text(l10n.timelineToolCopyFailed)),
              );
            }
            return null;
          }
        },
      );
    }

    return TimelineQuestionReceiptView(
      key: StudioDriverKeys.timelineUserInput(receiptItem.id),
      statusKind: statusKind,
      questionCount: validated.length,
      initiallyExpanded: widget.initiallyExpanded,
      entryBuilder: (context, index) {
        final feed = TimelineFeedContent.of(context);
        final isCurrent = current(context);
        Widget render(List<ChatBodyPresentation> fields) =>
            TimelineQuestionReceiptEntryView(
              index: index,
              entry: questionEntry(context, index, fields, feed, isCurrent),
            );
        if (catalog == null) return render(receiptItem.bodies);
        return TimelineVisibleRead<List<ChatBodyPresentation>>(
          key: ValueKey((catalog, index)),
          pending: const SizedBox(height: 24),
          retainWhileMounted: true,
          read: (feed, visible) =>
              readFields(feed, index, () => visible() && isCurrent()),
          builder: render,
        );
      },
      copyText: (context) async {
        final feed = TimelineFeedContent.of(context);
        final isCurrent = current(context);
        final blocks = <String>[];
        try {
          for (var index = 0; index < validated.length; index++) {
            final fields = await readFields(feed, index, isCurrent);
            if (!context.mounted || !isCurrent()) return null;
            final text = await questionEntry(
              context,
              index,
              fields,
              feed,
              isCurrent,
            ).copyText?.call();
            if (text == null) return null;
            if (text.isNotEmpty) blocks.add(text);
          }
          return blocks.join('\n\n');
        } catch (_) {
          if (context.mounted && isCurrent()) {
            ScaffoldMessenger.maybeOf(context)?.showSnackBar(
              SnackBar(content: Text(context.l10n.timelineToolCopyFailed)),
            );
          }
          return null;
        }
      },
    );
  }

  Widget _agent(BuildContext context) {
    final identity = chatObject(item.data['identity'], 'agent.identity');
    final outcome = chatObject(item.data['outcome'], 'agent.outcome');
    final summary = parseTimelineOutcome(outcome);
    final rawStatus = outcome['kind'];
    final statusLabel = rawStatus is String
        ? localizedOutcomeStatus(context, rawStatus)
        : '未知状态';
    final isIssue = rawStatus == 'failed' || rawStatus == 'denied';
    return _disclosure(
      Icons.smart_toy_outlined,
      '${identity['role'] ?? '智能体'} · $statusLabel',
      [
        TimelineOutcomeNotice(summary: summary, isIssue: isIssue),
        _metadata(identity),
        _rawRecord(),
      ],
      issue: isIssue,
    );
  }

  Widget _inference(BuildContext context) {
    final model = chatString(item.data['model'], 'inference.model');
    final outcome = chatObject(item.data['outcome'], 'inference.outcome');
    final summary = parseTimelineOutcome(outcome);
    final rawStatus = outcome['kind'];
    final statusLabel = rawStatus is String
        ? localizedOutcomeStatus(context, rawStatus)
        : '未知状态';
    final isIssue = rawStatus == 'failed';
    return _disclosure(Icons.model_training_outlined, '$model · $statusLabel', [
      TimelineOutcomeNotice(summary: summary, isIssue: isIssue),
      _metadata(item.data),
      _rawRecord(),
    ], issue: isIssue);
  }

  Widget _raw(BuildContext context) {
    if (item.data['origin'] == 'runtimeControl') {
      // This typed producer origin never held user input. Do not infer it from
      // notice text/payload shape or offer its envelope as historical content.
      return TimelineActivityRow(
        icon: Icons.info_outline,
        label: context.l10n.timelineRuntimeNotice,
        semanticsLabel: context.l10n.timelineRuntimeNoticeDetail,
        expandable: false,
      );
    }
    return _disclosure(
      Icons.data_object_outlined,
      item.data['notice'] is String ? item.data['notice'] as String : '原始内容',
      [for (final body in item.bodies) _body(body, code: true), _rawRecord()],
    );
  }

  Widget _record(IconData icon, String title, Map<String, Object?> data) =>
      _disclosure(icon, title, [
        _metadata(data),
        for (final body in item.bodies) _body(body),
        _rawRecord(),
      ]);
  Widget _metadata(Object? value) => StudioCodeBlock(
    text: const JsonEncoder.withIndent('  ').convert(value),
    horizontalScroll: false,
  );

  Widget _media() =>
      widget.attachmentBuilder?.call(item) ?? const SizedBox.shrink();

  Widget _rawRecord() => Material(
    type: MaterialType.transparency,
    child: TimelineActivityTileTheme(
      child: TimelineActivityDisclosure(
        titleBuilder: (context, expanded) => TimelineActivityRow(
          icon: Icons.data_object_outlined,
          label: context.l10n.timelineOutcomeRawRecord,
          expanded: expanded,
        ),
        children: [
          for (final body in item.bodies) _body(body, code: true),
          SelectableText(item.raw ?? ''),
        ],
      ),
    ),
  );
  Widget _unavailable(String title, String? diagnostic) =>
      _disclosure(Icons.info_outline, title, [
        if (diagnostic != null) Text(diagnostic),
        for (final body in item.bodies) _body(body, code: item.type == 'tool'),
        SelectableText(item.raw ?? ''),
        if (item.type == 'tool') Builder(builder: (_) => _media()),
      ]);
  Widget _disclosure(
    IconData icon,
    String title,
    List<Widget> children, {
    bool issue = false,
  }) => TimelineActivityTileTheme(
    child: TimelineActivityDisclosure(
      key: ValueKey(('item-disclosure', item.id)),
      initiallyExpanded: item.type == 'tool' && widget.initiallyExpanded,
      onExpansionChanged: item.type == 'tool'
          ? widget.onExpansionChanged
          : null,
      titleBuilder: (context, expanded) => TimelineActivityRow(
        icon: icon,
        label: title,
        isIssue: issue,
        expanded: expanded,
      ),
      children: children,
    ),
  );
  Widget _body(
    ChatBodyPresentation body, {
    bool code = false,
    bool disclosed = false,
    bool showCopy = true,
    Widget Function(Widget)? frameBody,
  }) {
    final id = '${item.id}:${body.key}';
    Widget render(String text, {required bool hasRange}) => code
        ? StudioCodeBlock(
            text: text,
            horizontalScroll: false,
            showCopyButton: showCopy && !hasRange,
          )
        : widget.bodyBuilder?.call(id, text) ??
              StudioPlainText(id: id, text: text);
    if (!body.hasInline && body.feedReference != null) {
      return TimelineFeedBodyConnector(
        itemId: item.id,
        reference: body.feedReference!,
        label: '${body.key} · ${body.byteLength} 字节',
        disclosed: disclosed,
        showCopy: showCopy,
        showInlineCopy: code || item.type == 'text',
        frameBody: frameBody,
        bodyBuilder: (text) => render(text, hasRange: true),
        witness: _contentWitness,
      );
    }
    if (item.type == 'text' && showCopy && disclosed && body.hasInline) {
      try {
        final text = body.text!;
        if (text.isNotEmpty) {
          return TimelineContentRangeView(
            itemId: item.id,
            contentKey: body.key,
            label: body.key,
            disclosed: true,
            loading: false,
            active: widget.isDisplayActive?.call() ?? true,
            canRead: true,
            frameBody: frameBody,
            window: BodyWindow(
              offset: 0,
              text: text,
              totalBytes: body.byteLength,
              eof: true,
            ),
            onExpansionChanged: (_) {},
            onNext: null,
            onCopy: () {
              if (widget.isDisplayActive?.call() == false) return;
              unawaited(Clipboard.setData(ClipboardData(text: text)));
            },
            witness: (text, _) =>
                _contentWitness(text, render(text, hasRange: true)),
          );
        }
      } on FormatException catch (error) {
        final message = Text('${body.key} · ${error.message}');
        return frameBody?.call(message) ?? message;
      }
    }
    Widget inline;
    final decoded = body.inlineText;
    if (decoded != null) {
      inline = _contentWitness(decoded, render(decoded, hasRange: false));
    } else {
      final bytes = body.inline;
      if (bytes == null) {
        inline = Text('${body.key} · 未提供内容或引用');
      } else {
        try {
          final text = utf8.decode(bytes);
          inline = _contentWitness(text, render(text, hasRange: false));
        } on FormatException catch (error) {
          inline = Text('${body.key} · ${error.message}');
        }
      }
    }
    return frameBody?.call(inline) ?? inline;
  }

  Widget _contentWitness(String text, Widget child) {
    final clock = widget.monotonicMicros;
    final onLayout = widget.onContentLayout;
    if (text.trim().isEmpty || clock == null || onLayout == null) return child;
    return ContentLayoutWitness(
      itemId: item.id,
      monotonicMicros: clock,
      onContentLayout: onLayout,
      isDisplayActive: widget.isDisplayActive,
      child: child,
    );
  }
}
