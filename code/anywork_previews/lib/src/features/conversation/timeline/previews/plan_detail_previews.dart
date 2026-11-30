import 'package:material_ui/material_ui.dart';
import 'package:flutter/widget_previews.dart';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/app/theme/studio_semantic_colors.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/features/conversation/interactions/views/plan_confirmation_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_detail_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/plan_receipt_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/question_receipt_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/plan_summary_card.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_markdown.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_workspace.dart';

// The frozen sample is shared with design/prototypes/plan-workspace/plan.js.
const _document = '''
# 优化项目搜索体验

让项目与会话更容易查找，并保留当前阅读位置。

## 实施范围

- 搜索时同时匹配项目名与会话标题。
- 保留最近使用的项目与当前选中会话。
- 覆盖空结果、长名称和窄窗口。

## 实施步骤

1. 整理现有搜索入口与交互。
2. 统一搜索结果和选中反馈。
3. 验证键盘操作与窗口缩放。

## 验证方式

检查搜索、切换和清空后的阅读位置，确保结果清楚、操作可达。
''';
const _feedback = '请先保留当前选中的会话，再补充空结果提示。';
const _error = '提交失败，请重试。';

Widget _markdown(String id) => TimelineMarkdown(
  id: 'preview:plan:$id',
  text: _document,
  onLink: (_) {},
  isSafeLink: (_) => false,
  imageBuilder: (_, _) => const SizedBox.shrink(),
);

Widget _host(
  String id, {
  PlanDetailStatus status = PlanDetailStatus.awaitingConfirmation,
  bool confirm = false,
  bool empty = false,
  bool feedback = false,
  bool submitting = false,
  bool error = false,
  bool fullWidth = false,
  bool history = false,
  bool summary = false,
  double textScale = 1,
}) => MaterialApp(
  debugShowCheckedModeBanner: false,
  locale: const Locale('zh'),
  theme: pureStudioTheme(locale: const Locale('zh')),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) => MediaQuery(
    data: MediaQuery.of(context)
        .copyWith(textScaler: TextScaler.linear(textScale)),
    child: ListTileTheme(data: Theme.of(context).listTileTheme, child: child!),
  ),
  home: Scaffold(
    key: ValueKey('plan-preview:$id'),
    body: Padding(
      padding: const EdgeInsets.all(16),
      child: summary
          ? const SingleChildScrollView(child: _SummaryCard())
          : history
          ? const _History()
          : LayoutBuilder(
              builder: (context, constraints) => Column(
                children: [
                  Expanded(
                    child: ConversationRightSidebar(
                      entries: [
                        ConversationSidebarPanelEntry(
                          kind: ConversationSidebarPanelKind.plan,
                          icon: Icons.description_outlined,
                          label: context.l10n.rightSidebarTabPlan,
                          badge: PlanDetailStatusBadge(status: status),
                          builder: (_) => PlanDetailView(
                            identity: 'preview:$id',
                            body: empty ? null : _markdown(id),
                          ),
                        ),
                      ],
                      activeKind: ConversationSidebarPanelKind.plan,
                      presentation: ConversationSidebarPresentation(
                        sideBySideFeasible: true,
                        isExpandedFull: fullWidth,
                      ),
                      onSelectKind: (_) {},
                      onToggleLayoutMode: () {},
                      onCollapse: () {},
                    ),
                  ),
                  if (confirm) ...[
                    const SizedBox(height: 12),
                    ConstrainedBox(
                      constraints: BoxConstraints(
                        maxHeight: constraints.maxHeight * .58,
                      ),
                      child: SingleChildScrollView(
                        primary: false,
                        child: _Feedback(
                          initialText: feedback ? _feedback : '',
                          submitting: submitting,
                          error: error ? _error : null,
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
    ),
  ),
);

class _SummaryCard extends StatefulWidget {
  const _SummaryCard();

  @override
  State<_SummaryCard> createState() => _SummaryCardState();
}

class _SummaryCardState extends State<_SummaryCard> {
  bool _expanded = false;

  @override
  Widget build(BuildContext context) => PlanSummaryCard(
    title: '优化项目搜索体验',
    expanded: _expanded,
    onToggle: () => setState(() => _expanded = !_expanded),
  );
}

/// Local editing only; preview callbacks never claim a business decision.
class _Feedback extends StatelessWidget {
  const _Feedback({
    required this.initialText,
    required this.submitting,
    required this.error,
  });
  final String initialText;
  final bool submitting;
  final String? error;

  @override
  Widget build(BuildContext context) => PlanConfirmationView(
    interactionId: 'preview-feedback',
    available: true,
    enabled: true,
    initialFeedback: initialText,
    submitting: submitting,
    error: error,
    onSubmitRevision: (_) {},
    onApprove: () {},
  );
}

class _History extends StatelessWidget {
  const _History();

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final receipts = [
      (
        title: '优化项目搜索体验',
        statusLabel: l10n.interactionPlanApproved,
        icon: Icons.check_rounded,
        tone: StudioTone.success,
        feedback: '',
        hasDoc: true,
        expanded: false,
      ),
      (
        title: '优化项目搜索体验',
        statusLabel: l10n.planDetailRevisionRequested,
        icon: Icons.edit_outlined,
        tone: StudioTone.brand,
        feedback: _feedback,
        hasDoc: true,
        expanded: true,
      ),
      (
        title: l10n.interactionPlanDetailsTitle,
        statusLabel: l10n.planReceiptStatusCancelled,
        icon: Icons.close_rounded,
        tone: StudioTone.neutral,
        feedback: '',
        hasDoc: false,
        expanded: false,
      ),
      (
        title: l10n.interactionPlanDetailsTitle,
        statusLabel: l10n.planReceiptStatusAnswered,
        icon: Icons.description_outlined,
        tone: StudioTone.neutral,
        feedback: '',
        hasDoc: false,
        expanded: false,
      ),
    ];
    return SelectionArea(
      child: SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (var index = 0; index < receipts.length; index++) ...[
              if (index > 0) const SizedBox(height: 12),
              PlanReceiptView(
                title: receipts[index].title,
                statusLabel: receipts[index].statusLabel,
                icon: receipts[index].icon,
                tone: receipts[index].tone,
                initiallyExpanded: receipts[index].expanded,
                feedback: receipts[index].feedback.isEmpty
                    ? null
                    : Text(receipts[index].feedback),
                children: receipts[index].hasDoc
                    ? [_markdown('history:$index')]
                    : const [],
              ),
            ],
            const SizedBox(height: 12),
            TimelineQuestionReceiptView(
              statusKind: 'resolved',
              questionCount: 2,
              initiallyExpanded: true,
              entriesBuilder: (_) => const [
                TimelineQuestionReceiptEntry(
                  redacted: false,
                  headers: [Text('搜索匹配策略')],
                  bodies: [Text('是否同时匹配项目名与会话标题？')],
                  options: [
                    TimelineQuestionOptionEntry(
                      label: Text('同时匹配'),
                      description: Text('项目与会话一起检索'),
                    ),
                    TimelineQuestionOptionEntry(label: Text('仅匹配当前项目')),
                  ],
                  answers: [Text('同时匹配')],
                ),
                TimelineQuestionReceiptEntry(redacted: true),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

@Preview(name: 'Plan / drafting', group: 'Plan workspace', size: Size(760, 720))
Widget planDraftingPreview() =>
    _host('drafting', status: PlanDetailStatus.drafting, empty: true);

@Preview(name: 'Plan / awaiting', group: 'Plan workspace', size: Size(760, 720))
Widget planAwaitingPreview() => _host('awaiting', confirm: true);

@Preview(name: 'Plan / feedback', group: 'Plan workspace', size: Size(760, 720))
Widget planFeedbackPreview() =>
    _host('feedback', confirm: true, feedback: true);

@Preview(
  name: 'Plan / submitting',
  group: 'Plan workspace',
  size: Size(760, 720),
)
Widget planSubmittingPreview() =>
    _host('submitting', confirm: true, feedback: true, submitting: true);

@Preview(name: 'Plan / error', group: 'Plan workspace', size: Size(760, 720))
Widget planErrorPreview() =>
    _host('error', confirm: true, feedback: true, error: true);

@Preview(name: 'Plan / revision', group: 'Plan workspace', size: Size(760, 720))
Widget planRevisionPreview() =>
    _host('revision', status: PlanDetailStatus.revisionRequested);

@Preview(name: 'Plan / approved', group: 'Plan workspace', size: Size(760, 720))
Widget planApprovedPreview() =>
    _host('approved', status: PlanDetailStatus.approved);

@Preview(name: 'Plan / full', group: 'Plan workspace', size: Size(1040, 720))
Widget planFullPreview() =>
    _host('full', status: PlanDetailStatus.approved, fullWidth: true);

@Preview(name: 'Plan / narrow', group: 'Plan workspace', size: Size(360, 760))
Widget planNarrowPreview() => _host('narrow', confirm: true);

@Preview(name: 'Plan / large', group: 'Plan workspace', size: Size(360, 900))
Widget planLargePreview() => _host('large', confirm: true, textScale: 1.5);

@Preview(name: 'Plan / short', group: 'Plan workspace', size: Size(640, 480))
Widget planShortPreview() => _host('short', confirm: true);

@Preview(name: 'Plan / history', group: 'Plan workspace', size: Size(760, 720))
Widget planHistoryPreview() => _host('history', history: true);

@Preview(
  name: 'Plan / summary card',
  group: 'Plan workspace',
  size: Size(760, 320),
)
Widget planSummaryCardPreview() => _host('summary', summary: true);

@Preview(
  name: 'Plan / summary narrow',
  group: 'Plan workspace',
  size: Size(320, 700),
)
Widget planSummaryCardNarrowPreview() =>
    _host('summary-narrow', summary: true, textScale: 1.5);
