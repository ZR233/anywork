import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:flutter/widget_previews.dart';
import 'package:anywork/src/shared/composer_configuration_bar.dart';
import 'package:material_ui/material_ui.dart';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/models/composer_primary_action.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/platform/dropped_file.dart';
import 'package:anywork/src/platform/external_url_launcher.dart';
import 'package:anywork/src/features/conversation/composer/state/composer_input_state.dart';
import 'package:anywork/src/features/conversation/composer/state/start_backend_view_state.dart';
import 'package:anywork/src/features/conversation/composer/view_models/composer_actions.dart';
import 'package:anywork/src/features/conversation/composer/views/prompt_composer_view.dart';
import 'package:anywork/src/features/conversation/composer/views/prompt_composer_exceptions.dart';
import 'package:anywork/src/features/conversation/composer/views/composer_submission_status.dart';
import 'package:anywork/src/features/conversation/composer/views/composer_submission_body.dart';
import 'package:anywork/src/features/conversation/composer/views/composer_route_selectors.dart';
import 'package:anywork/src/features/conversation/composer/views/start_model_selector_view.dart';
import 'package:anywork/src/features/conversation/composer/views/start_environment_view.dart';
import 'package:anywork/src/features/status/session_selectors.dart';
import 'package:anywork/src/shared/composer_action_button.dart';
import 'package:anywork/src/shared/session_reference_widgets.dart';

import '../../timeline/previews/message_attachment_previews.dart';
import '../../timeline/previews/timeline_preview_fixtures.dart';

@Preview(name: 'Composer / 可编辑纯输入', group: 'Composer', size: Size(760, 340))
@Preview(name: 'Composer / 窄窗', group: 'Composer', size: Size(360, 460))
@Preview(
  name: 'Composer / Native 运行期可编辑 · 2×字号压力',
  group: 'Composer',
  size: Size(380, 460),
  textScaleFactor: 2,
)
Widget composerInputPreview() =>
    _composerPreviewHost(const _PreviewInput(key: ValueKey('native-editable')));

const _referencePreviewSources = [
  SessionReference(
    threadId: 'reference-release',
    title: '桌面版发布计划',
    workspaceId: 'project-a',
  ),
  SessionReference(
    threadId: 'reference-design',
    title: '桌面版发布计划',
    workspaceId: 'project-b',
  ),
  SessionReference(
    threadId: 'reference-long',
    title: '跨项目讨论：长标题、紧凑标签与输入空间的平衡',
    workspaceId: 'project-b',
  ),
];

@Preview(
  name: 'Composer / 引用会话 · 拖放与 @',
  group: 'Composer',
  size: Size(760, 620),
)
@Preview(
  name: 'Composer / 引用会话 · 窄窗大字',
  group: 'Composer',
  size: Size(360, 620),
  textScaleFactor: 1.8,
)
Widget sessionReferencesComposerPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('native-session-references'),
    initialText: '请参考这些会话，整理下一步计划。',
    initialReferences: [
      SessionReference(
        threadId: 'reference-release',
        title: '桌面版发布计划',
        workspaceId: 'project-a',
      ),
    ],
    referenceCandidates: _referencePreviewSources,
  ),
);

@Preview(name: '输入异常 / 01 中文正常输入', group: '输入异常', size: Size(760, 300))
Widget composerNormalChinesePreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('exceptions-normal'),
    initialText: '请整理本周的评审反馈，列出需要跟进的三项工作。',
  ),
);

@Preview(name: '输入异常 / 02 模型不可用', group: '输入异常', size: Size(760, 320))
@Preview(
  name: '输入异常 / 02 模型不可用 · 窄窗工具栏换模型',
  group: '输入异常',
  size: Size(280, 460),
  textScaleFactor: 1.6,
)
Widget composerModelBlockedPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('exceptions-model'),
    scenario: _ExceptionScenario.model,
    initialText: '请根据设计稿检查项目选择器的交互。',
  ),
);

@Preview(name: '输入异常 / 03 工作区阻塞可重试恢复', group: '输入异常', size: Size(760, 320))
Widget composerRecoveryPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('exceptions-recovery'),
    scenario: _ExceptionScenario.recovery,
    initialText: '比较这两个提交，说明对现有会话的影响。',
  ),
);

@Preview(
  name: '输入异常 / 04 窄窗长诊断（点击原因行打开并复制）',
  group: '输入异常',
  size: Size(320, 600),
  textScaleFactor: 1.6,
)
Widget composerLongDiagnosticPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('exceptions-narrow'),
    scenario: _ExceptionScenario.longDiagnostic,
    initialText: '保留这份待发送的草稿。',
  ),
);

@Preview(name: '输入异常 / 05 起始页创建卡外阻塞', group: '输入异常', size: Size(760, 380))
Widget composerCreationExceptionPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('exceptions-start'),
    scenario: _ExceptionScenario.recovery,
    newConversation: true,
    showEnvironment: true,
    initialText: '整理项目启动前需要确认的事项。',
  ),
);

enum _ExceptionScenario { normal, model, recovery, longDiagnostic }

/// Focus the input, type `$office-`, then use arrows / Tab / Enter or click.
/// The Chinese context remains editable; no backend or directory scan is used.
@Preview(
  name: 'Composer / 中文上下文 · 技能补全',
  group: 'Composer',
  size: Size(760, 680),
)
Widget composerSkillCompletionPreview() => _composerPreviewHost(
  SizedBox(
    height: 620,
    child: Align(
      alignment: Alignment.bottomCenter,
      child: _PreviewInput(
        key: const ValueKey('native-skills'),
        initialText: '请结合本项目的资料，使用 \$office-',
        skills: [
          for (final entry in const {
            'office': '处理办公文档与资料',
            'office-docx': '编写与整理中文文档',
            'office-pptx': '制作结构清晰的演示文稿',
            'office-xlsx': '整理表格并分析业务数据',
            'office-pdf': '阅读并提取 PDF 文档内容',
            'office-chart': '将业务数据整理为图表',
            'office-review': '检查文档内容与格式',
            'office-slides': '规划汇报内容与页面结构',
          }.entries)
            SkillSummaryView(
              name: entry.key,
              description: entry.value,
              source: 'project',
              providerId: 'preview',
              modelInvocable: true,
              userInvocable: true,
              resourceBase: const SkillResourceBaseView(
                SkillResourceBaseKind.opaque,
                'preview',
              ),
            ),
        ],
      ),
    ),
  ),
);

@Preview(name: 'Composer / 本地引用与剪贴板图片', group: 'Composer', size: Size(760, 420))
@Preview(name: 'Composer / 附件窄窗', group: 'Composer', size: Size(360, 480))
Widget composerAttachmentsPreview() => _composerPreviewHost(
  _PreviewInput(
    key: const ValueKey('native-attachments'),
    attachments: [
      ...TimelinePreviewFixtures.composerAttachments,
      AttachmentRef(
        id: 'clipboard-bmp',
        modality: AttachmentModalityView.image,
        mediaType: 'image/bmp',
        filename: 'bands.bmp',
        previewBytes: attachmentPreviewBmp(),
        source: AttachmentSource.bytes('bands.bmp', attachmentPreviewBmp()),
      ),
      const AttachmentRef(
        id: 'remote-image',
        modality: AttachmentModalityView.image,
        mediaType: 'image/png',
        filename: 'remote.png',
        source: AttachmentSource.remoteUrl('https://example.com/remote.png'),
      ),
    ],
  ),
);

@Preview(
  name: 'Composer / Speed · Demo GPT-6.2 Sol',
  group: 'Composer',
  size: Size(900, 340),
)
Widget composerSpeedPreview() => _composerPreviewHost(
  const _PreviewInput(key: ValueKey('native-speed'), newConversation: true),
  locale: const Locale('en'),
);

@Preview(
  name: 'Composer / Native 新会话 · 宽窗',
  group: 'Composer',
  size: Size(760, 340),
)
@Preview(
  name: 'Composer / 普通窄窗 · 280px',
  group: 'Composer',
  size: Size(280, 340),
)
@Preview(
  name: 'Composer / 普通窄窗 · 340px',
  group: 'Composer',
  size: Size(340, 340),
)
@Preview(
  name: 'Composer / 普通窄窗 · 360px',
  group: 'Composer',
  size: Size(360, 340),
)
@Preview(
  name: 'Composer / Native 新会话 · 2×字号压力',
  group: 'Composer',
  size: Size(380, 460),
  textScaleFactor: 2,
)
Widget composerCreationPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('native-creation'),
    newConversation: true,
    initialText: '创建一个新会话，梳理当前项目的实现边界。',
  ),
);

@Preview(name: 'Composer / 运行中停止', group: 'Composer', size: Size(1040, 220))
Widget composerStopPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('native-running'),
    initialText: '',
    execution: AgentExecutionView(
      id: 'preview-run',
      phase: AgentExecutionPhase.running,
    ),
  ),
);

@Preview(name: 'Composer / 主操作全部状态', group: 'Composer', size: Size(760, 180))
Widget composerActionStatesPreview() => _composerPreviewHost(
  Builder(
    builder: (context) {
      final l10n = context.l10n;
      final states = [
        (ComposerActionButtonState.send, l10n.composerSend, true),
        (
          ComposerActionButtonState.sendAndContinue,
          l10n.composerSendAndContinue,
          true,
        ),
        (ComposerActionButtonState.stop, l10n.composerStop, true),
        (
          ComposerActionButtonState.continueConversation,
          l10n.composerContinueTooltip,
          true,
        ),
        (ComposerActionButtonState.busy, l10n.composerStopping, true),
        (ComposerActionButtonState.send, l10n.composerSend, false),
        (
          ComposerActionButtonState.readOnly,
          l10n.composerAgentReadOnlyTitle,
          false,
        ),
      ];
      return Wrap(
        spacing: 24,
        runSpacing: 16,
        children: [
          for (final (state, label, enabled) in states)
            Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                ComposerActionButton(
                  state: state,
                  tooltip: label,
                  onPressed: enabled ? () {} : null,
                ),
                const SizedBox(height: 8),
                Text(
                  !enabled && state == ComposerActionButtonState.send
                      ? '$label（禁用）'
                      : label,
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ],
            ),
        ],
      );
    },
  ),
);

@Preview(name: 'Composer / 失败正文可选择复制', group: 'Composer', size: Size(760, 640))
Widget composerSubmissionPreview() => _composerPreviewHost(
  const _PreviewInput(
    key: ValueKey('native-submission'),
    showSubmission: true,
    initialText: '这份新草稿不受旧提交的重试或移除影响。',
  ),
);

Widget _composerPreviewHost(
  Widget child, {
  Locale locale = const Locale('zh'),
}) => MaterialApp(
  debugShowCheckedModeBanner: false,
  locale: locale,
  theme: pureStudioTheme(locale: locale),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) =>
      ListTileTheme(data: Theme.of(context).listTileTheme, child: child!),
  home: Scaffold(
    body: Center(
      child: SingleChildScrollView(
        child: Padding(padding: const EdgeInsets.all(16), child: child),
      ),
    ),
  ),
);

class _PreviewInput extends StatefulWidget {
  const _PreviewInput({
    this.initialReferences = const [],
    this.referenceCandidates = const [],
    required super.key,
    this.showSubmission = false,
    this.newConversation = false,
    this.showEnvironment = false,
    this.initialText = '输入下一条消息',
    this.execution,
    this.attachments = const [],
    this.scenario = _ExceptionScenario.normal,
    this.skills = const [],
  });
  final bool showSubmission;
  // Preview-only distinction; production owns creation layout and controls.
  final bool newConversation;
  final bool showEnvironment;
  final String initialText;
  final AgentExecutionView? execution;
  final List<AttachmentRef> attachments;
  final _ExceptionScenario scenario;
  final List<SkillSummaryView> skills;
  final List<SessionReference> initialReferences;
  final List<SessionReference> referenceCandidates;

  @override
  State<_PreviewInput> createState() => _PreviewInputState();
}

// Preview-only editing data, not another production draft owner.
class _PreviewInputState extends State<_PreviewInput>
    implements ComposerActions {
  late String _text = widget.initialText;
  String? _serviceTier;
  var _workspaceMode = ThreadWorkspaceMode.local;
  DelegationMode? _delegationMode;
  DelegationPreference? _delegationPreference;
  bool _workspaceRecovered = false;
  late bool _showSubmission = widget.showSubmission;
  ComposerSubmissionPhase _submissionPhase = ComposerSubmissionPhase.failed;
  String? _submittedText;
  late String _accountId = widget.scenario == _ExceptionScenario.model
      ? 'disabled-preview-account'
      : 'preview-account';
  late String _modelId = widget.scenario == _ExceptionScenario.model
      ? 'retired-preview-model'
      : 'preview-model';

  bool get _modelBlocked => _accountId == 'disabled-preview-account';
  bool get _recoveryBlocked =>
      !_workspaceRecovered &&
      (widget.scenario == _ExceptionScenario.recovery ||
          widget.scenario == _ExceptionScenario.longDiagnostic);

  StudioRecoveryIssue get _recoveryIssue => StudioRecoveryIssue(
    id: 'fixture-worktree-recovery',
    scope: RecoveryIssueScope.thread,
    category: RecoveryIssueCategory.repository,
    impact: RecoveryIssueImpact.executionBlocked,
    availableActions: const [RecoveryIssueAction.retry],
    workspaceId: 'demo-project',
    threadId: 'demo-conversation',
    detail: widget.scenario == _ExceptionScenario.longDiagnostic
        ? '工作区状态核验未完成。上次准备在切换工作树时中断，'
              '共享目录中保留了待核验的分支引用，请重新检查。\n\n'
              '/home/demo/projects/研究工作区/交付准备/起始页/会话工作区/preview-input-layout\n\n'
              '阶段：验证项目根目录 → 检查工作树元数据 → 核对分支。'
              '当前只读历史仍可用；已编辑的消息和附件未发送。'
        : '工作树的上一次准备没有完成，重新检查工作区后可以发送。',
  );

  void _selectModel(String accountId, String modelId) => setState(() {
    _accountId = accountId;
    _modelId = modelId;
  });

  late List<SessionReference> _references = widget.initialReferences;
  List<SessionReference> _submittedReferences = const [];

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      if (_showSubmission) ...[
        ComposerSubmissionBody(
          submission: ComposerSubmission(
            inputId: 'preview-failed-submission',
            text:
                '**冻结的上一条输入**\n\n'
                '```dart\n  final value = 1;\n```\n\n'
                '[安全链接](https://example.com/guide)\n\n'
                '[不可打开的链接](javascript:alert)\n\n'
                '![外部图片](https://example.com/image.png)',
            attachments: const [],
            phase: _submissionPhase,
          ),
          isSafeLink: (raw) => safeExternalWebUrl(raw) != null,
          onLink: (_) {},
        ),
        ComposerSubmissionStatus(
          phase: _submissionPhase,
          error: StateError('合成失败：请求未完成。'),
          actionTarget: 'preview-failed-submission',
          onRetry: () => setState(
            () => _submissionPhase = ComposerSubmissionPhase.accepted,
          ),
          onRemove: () => setState(() => _showSubmission = false),
        ),
        const SizedBox(height: 16),
      ],
      if (_submittedText case final message?)
        ComposerSubmissionBody(
          submission: ComposerSubmission(
            inputId: 'preview-current-draft',
            text: message,
            sessionReferences: _submittedReferences,
            attachments: const [],
            phase: ComposerSubmissionPhase.accepted,
          ),
          isSafeLink: (raw) => safeExternalWebUrl(raw) != null,
          onLink: (_) {},
        ),
      if (widget.referenceCandidates.isNotEmpty)
        for (final reference in widget.referenceCandidates)
          SessionReferenceDragSource(
            reference: reference,
            child: ListTile(
              title: Text(
                reference.title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
              subtitle: Text(
                reference.workspaceId == 'project-a' ? 'anywork' : '设计项目',
              ),
            ),
          ),
      PromptComposerView(
        referenceProjectNames: const {
          'project-a': 'anywork',
          'project-b': '设计项目',
        },
        skillCompletionScope:
            widget.skills.isEmpty && widget.referenceCandidates.isEmpty
            ? null
            : 'preview',
        sessionCatalogBuilder: widget.referenceCandidates.isEmpty
            ? null
            : (query, builder) => builder(
                SessionReferenceOptions(
                  candidates: [
                    if (query != null)
                      for (final reference in widget.referenceCandidates)
                        if (reference.title.contains(query) ||
                            reference.workspaceId.contains(query))
                          SessionReferenceCandidate(
                            reference: reference,
                            projectName: reference.workspaceId == 'project-a'
                                ? 'anywork'
                                : '设计项目',
                            updatedAt: DateTime.utc(2026, 5, 10, 9, 30),
                          ),
                  ],
                ),
              ),
        skills: widget.skills,
        targetKey: widget.key!,
        creationCard: widget.newConversation,
        environmentBar: widget.showEnvironment
            ? StartEnvironmentView(
                projectSelector: const Padding(
                  padding: EdgeInsets.symmetric(horizontal: 8),
                  child: Text('示例项目'),
                ),
                defaultMode: DelegationMode.automatic,
                defaultPreference: DelegationPreference.balanced,
                modeOverride: _delegationMode,
                preferenceOverride: _delegationPreference,
                workspaceMode: _workspaceMode,
                isStandalone: false,
                enabled: true,
                onModeChanged: (value) =>
                    setState(() => _delegationMode = value),
                onPreferenceChanged: (value) =>
                    setState(() => _delegationPreference = value),
                onWorkspaceModeChanged: (value) =>
                    setState(() => _workspaceMode = value),
              )
            : null,
        actions: this,
        diagnostics: PromptComposerDiagnostics(
          modelDetail: _modelBlocked ? '此合成账号的原模型已停用。' : null,
          onRetryRecovery: _recoveryBlocked
              ? (_) => setState(() => _workspaceRecovered = true)
              : null,
          actionFailure:
              !_workspaceRecovered &&
                  widget.scenario == _ExceptionScenario.longDiagnostic
              ? StateError('另一个诊断：没有完成附件引用的读取。')
              : null,
        ),
        state: ComposerInputState(
          blocker: _modelBlocked
              ? const ComposerModelBlocker()
              : _recoveryBlocked
              ? ComposerRecoveryBlocker(_recoveryIssue)
              : null,
          composer: ComposerThreadState.idle(
            draft: _text,
            attachments: widget.attachments,
            sessionReferences: _references,
          ),
          enabled: true,
          nowMs: 0,
          execution: widget.execution,
        ),
        selectorBar: ComposerConfigurationBar(
          moreTooltip: context.l10n.acpConfigMoreLabel,
          entries: [
            ComposerConfigurationEntry(
              id: 'mode',
              inline: _modeSelector(false),
              measureInlineWidth: _modeSelector(false).measureInlineWidth,
              menuItem: _modeSelector(true),
            ),
            if (widget.newConversation) ...[
              ComposerConfigurationEntry(
                id: 'native-model',
                inline: _startModelSelector(false),
                measureInlineWidth: _startModelSelector(false)
                    .measureInlineWidth,
                menuItem: _startModelSelector(true),
              ),
              ComposerConfigurationEntry(
                id: 'native-effort',
                inline: _startEffortSelector(false),
                measureInlineWidth: _startEffortSelector(false)
                    .measureInlineWidth,
                menuItem: _startEffortSelector(true),
              ),
              ?serviceTierConfigurationEntry(
                accounts: _previewAccounts,
                accountId: 'preview-account',
                modelId: 'preview-model',
                serviceTier: _serviceTier,
                enabled: true,
                onSelected: (value) => setState(() => _serviceTier = value),
              ),
            ] else
              ...modelRouteConfigurationEntries(
                accounts: _previewAccounts,
                pending: false,
                accountId: _accountId,
                modelId: _modelId,
                effort: 'high',
                serviceTier: _serviceTier,
                available: !_modelBlocked,
                routeBlockerPresented: _modelBlocked,
                unavailableReason:
                    context.l10n.statusModelRouteUnavailableFallback,
                onModelSelected: _selectModel,
                onEffortSelected: (_) {},
                onServiceTierSelected: (value) =>
                    setState(() => _serviceTier = value),
              ),
          ],
        ),
      ),
    ],
  );

  SessionModeSelector _modeSelector(bool inMenu) => SessionModeSelector(
    inMenu: inMenu,
    catalog: const ThreadModeCatalogView(),
    mode: ThreadModeId.auto,
    enabled: widget.execution == null,
    onSelected: (_) {},
  );

  StartModelSelectorView _startModelSelector(bool inMenu) =>
      StartModelSelectorView(
        inMenu: inMenu,
        state: _previewStartBackend,
        onSelectModel: (_, _) {},
        onSelectService: (_) {},
        onManageServices: () {},
      );

  ReasoningEffortSelector _startEffortSelector(bool inMenu) =>
      ReasoningEffortSelector(
        inMenu: inMenu,
        accounts: _previewAccounts,
        accountId: 'preview-account',
        modelId: 'preview-model',
        effort: 'high',
        onEffortSelected: (_) {},
      );

  @override
  void updateText(String text) => setState(() => _text = text);
  @override
  void updateSessionReferences(List<SessionReference> references) =>
      setState(() => _references = references);
  @override
  void submit() => setState(() {
    _submittedText = _text;
    _submittedReferences = _references;
    _references = const [];
    _text = '';
  });
  @override
  void cancelPreparation() {}
  @override
  void stop(String expectedExecutionId) {}
  @override
  void continueConversation() {}
  @override
  Future<void> removeAttachment(String attachmentId) async {}
  @override
  void addUrl(String url) {}
  @override
  void pickAttachments(bool Function() isCurrent) {}
  @override
  Future<void> dropAttachments(
    List<DroppedFileTransfer> files,
    bool Function() isCurrent,
  ) async {}
  @override
  void paste(ComposerTextPaste textPaste) {
    if (textPaste.isCurrent()) textPaste.invoke();
  }
}

final _previewAccounts = [
  ModelSelectionAccount(
    id: 'preview-account',
    name: 'OpenAI（预览）',
    usesChatGptPlan: true,
    brandKey: 'openai',
    billingKind: null,
    models: const [
      AccountModelView(
        modelId: 'preview-model',
        displayName: 'Demo GPT-6.2 Sol',
        reasoningEfforts: ['low', 'high'],
        inputCapabilities: [
          ModelInputCapabilityView(
            modality: ModelModalityView.text,
            sources: [],
          ),
          ModelInputCapabilityView(
            modality: ModelModalityView.image,
            sources: [ModelInputSourceView.local],
          ),
        ],
        serviceTiers: ModelServiceTierParameterView(
          candidates: [
            ModelServiceTierView(id: 'priority', displayName: 'Fast'),
            ModelServiceTierView(id: 'ultrafast', displayName: 'Ultrafast'),
          ],
        ),
        typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
      ),
    ],
  ),
  ModelSelectionAccount(
    id: 'preview-gemini',
    name: 'Gemini（预览）',
    brandKey: 'gemini',
    billingKind: null,
    models: const [
      AccountModelView(
        modelId: 'preview-gemini-model',
        displayName: 'Demo Gemini',
        reasoningEfforts: [],
        inputCapabilities: [
          ModelInputCapabilityView(
            modality: ModelModalityView.text,
            sources: [],
          ),
          ModelInputCapabilityView(
            modality: ModelModalityView.image,
            sources: [ModelInputSourceView.local],
          ),
          ModelInputCapabilityView(
            modality: ModelModalityView.audio,
            sources: [ModelInputSourceView.local],
          ),
        ],
        typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
      ),
    ],
  ),
];

// Synthetic summaries only: no account configuration or service is accessed.
final _previewStartBackend = StartBackendViewState(
  modelAccounts: _previewAccounts,
  modelAccountId: 'preview-account',
  modelId: 'preview-model',
  services: const [
    StartBackendServiceItem(
      id: 'preview-acp-service',
      name: '合成 ACP 服务',
      enabled: true,
    ),
  ],
  nativeEnabled: true,
  enabled: true,
  loading: false,
);
