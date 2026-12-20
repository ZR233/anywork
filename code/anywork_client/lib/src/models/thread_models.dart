import 'attachment_models.dart';
import 'interaction_models.dart';
import 'runtime_models.dart';
import 'thread_activity_models.dart';
import 'thread_directory_models.dart';
import 'timeline_models.dart' show TimelineTodoListUpdate;
import 'turn_models.dart';

enum ThreadTextChannel { user, parentAgent, commentary, finalAnswer }

final class ThreadAttachmentView {
  const ThreadAttachmentView({
    required this.id,
    required this.modality,
    required this.mediaType,
    required this.byteSize,
    this.filename,
    this.width,
    this.height,
    this.storage = const SnapshotAttachmentStorage(),
  });

  final String id;
  final AttachmentModalityView modality;
  final String mediaType;
  final String? filename;
  final int? width;
  final int? height;
  final int? byteSize;
  final AttachmentStorage storage;
}

/// 内容字段身份（与后端 `BridgeContentField` 一一对应）。
///
/// 身份只由字段判别式决定，**不**从内容字符串推断：正文落在哪个 domain 字段完全由这里
/// 指定。推理分块用逻辑 `chunkIndex` 保持块身份，删除一块不会让其它块移动。
sealed class ThreadContentFieldView {
  const ThreadContentFieldView();

  /// 值语义键：判别分支 + 逻辑索引（分块、payload、问答位置与子字段）。
  ///
  /// 字段身份是**值**，不是对象实例：FRB 每帧解码出的参数化字段都是新实例，独立解码的
  /// 同值字段必须相等，否则详情引用表会随帧增长（design/26 §26.7）。
  Object get identityKey;

  @override
  bool operator ==(Object other) =>
      other is ThreadContentFieldView && other.identityKey == identityKey;

  @override
  int get hashCode => identityKey.hashCode;
}

final class ThreadTextFieldView extends ThreadContentFieldView {
  const ThreadTextFieldView();

  @override
  Object get identityKey => (ThreadTextFieldView,);
}

final class ThreadThinkingSummaryFieldView extends ThreadContentFieldView {
  const ThreadThinkingSummaryFieldView(this.chunkIndex);
  final int chunkIndex;

  @override
  Object get identityKey => (ThreadThinkingSummaryFieldView, chunkIndex);
}

final class ThreadThinkingContentFieldView extends ThreadContentFieldView {
  const ThreadThinkingContentFieldView(this.chunkIndex);
  final int chunkIndex;

  @override
  Object get identityKey => (ThreadThinkingContentFieldView, chunkIndex);
}

final class ThreadToolArgumentsFieldView extends ThreadContentFieldView {
  const ThreadToolArgumentsFieldView();

  @override
  Object get identityKey => (ThreadToolArgumentsFieldView,);
}

final class ThreadToolResultFieldView extends ThreadContentFieldView {
  const ThreadToolResultFieldView();

  @override
  Object get identityKey => (ThreadToolResultFieldView,);
}

final class ThreadPlanDocumentFieldView extends ThreadContentFieldView {
  const ThreadPlanDocumentFieldView();

  @override
  Object get identityKey => (ThreadPlanDocumentFieldView,);
}

final class ThreadPlanFeedbackFieldView extends ThreadContentFieldView {
  const ThreadPlanFeedbackFieldView();

  @override
  Object get identityKey => (ThreadPlanFeedbackFieldView,);
}

/// 工具一次执行附加的开放产物正文：只在 canonical 映射与详情查看边界编码。
///
/// 预览里的产物数组可以为空而原文仍然存在；只要本字段的详情引用还在，消费者就保留按需
/// 读取入口，不能按预览数组长度判断“没有产物”。
final class ThreadToolOutputArtifactsFieldView extends ThreadContentFieldView {
  const ThreadToolOutputArtifactsFieldView();

  @override
  Object get identityKey => (ThreadToolOutputArtifactsFieldView,);
}

/// 原始记录的一段正文：`payloadIndex` 是它在原记录里的顺序。
final class ThreadRawPayloadFieldView extends ThreadContentFieldView {
  const ThreadRawPayloadFieldView(this.payloadIndex);
  final int payloadIndex;

  @override
  Object get identityKey => (ThreadRawPayloadFieldView, payloadIndex);
}

/// 普通问答正文域：问题位置 + 该问题内的一段可展示正文。
///
/// 问答的标题、问题、选项与答案共享同一条内容预算，因此身份必须细到"哪一段"，而不是整条问答。
final class ThreadToolUserInputFieldView extends ThreadContentFieldView {
  const ThreadToolUserInputFieldView({
    required this.questionIndex,
    required this.part,
  });

  final int questionIndex;
  final ThreadUserInputFieldPartView part;

  @override
  Object get identityKey =>
      (ThreadToolUserInputFieldView, questionIndex, part.identityKey);
}

/// 普通问答投影里一段可展示正文的位置（与后端 `BridgeThreadUserInputFieldPart` 一一对应）。
sealed class ThreadUserInputFieldPartView {
  const ThreadUserInputFieldPartView();

  /// 值语义键：判别分支 + 选项/答案索引。
  Object get identityKey;

  @override
  bool operator ==(Object other) =>
      other is ThreadUserInputFieldPartView && other.identityKey == identityKey;

  @override
  int get hashCode => identityKey.hashCode;
}

final class ThreadUserInputHeaderFieldPartView
    extends ThreadUserInputFieldPartView {
  const ThreadUserInputHeaderFieldPartView();

  @override
  Object get identityKey => (ThreadUserInputHeaderFieldPartView,);
}

final class ThreadUserInputQuestionFieldPartView
    extends ThreadUserInputFieldPartView {
  const ThreadUserInputQuestionFieldPartView();

  @override
  Object get identityKey => (ThreadUserInputQuestionFieldPartView,);
}

final class ThreadUserInputAnswerFieldPartView
    extends ThreadUserInputFieldPartView {
  const ThreadUserInputAnswerFieldPartView(this.answerIndex);
  final int answerIndex;

  @override
  Object get identityKey => (ThreadUserInputAnswerFieldPartView, answerIndex);
}

final class ThreadUserInputOptionLabelFieldPartView
    extends ThreadUserInputFieldPartView {
  const ThreadUserInputOptionLabelFieldPartView(this.optionIndex);
  final int optionIndex;

  @override
  Object get identityKey =>
      (ThreadUserInputOptionLabelFieldPartView, optionIndex);
}

final class ThreadUserInputOptionDescriptionFieldPartView
    extends ThreadUserInputFieldPartView {
  const ThreadUserInputOptionDescriptionFieldPartView(this.optionIndex);
  final int optionIndex;

  @override
  Object get identityKey =>
      (ThreadUserInputOptionDescriptionFieldPartView, optionIndex);
}

enum SkillResourceBaseKind { directory, url, opaque }

final class SkillResourceBaseView {
  const SkillResourceBaseView(this.kind, this.value);
  final SkillResourceBaseKind kind;
  final String value;
}

/// 合并已采纳 Turn 事实与候选 Turn 的唯一共享规则。
///
/// [StudioTurnView.revision] 来自同一 Thread 的 core commit sequence，可跨
/// Turn 身份比较；不是每 Turn 局部计数，也不跨 Thread 比较。只有候选
/// revision 严格大于已采纳值才替换，小于或等于一律保留已采纳值，相同修订的
/// 不同身份不制造额外顺序，[StudioTurnView.updatedAt] 不参与比较。同一
/// Turn 身份上已采纳的终态事实不可被 busy 候选回退。
StudioTurnView? newestSessionTurn(
  StudioTurnView? alreadyAdopted,
  StudioTurnView? candidate,
) {
  if (alreadyAdopted == null) return candidate;
  if (candidate == null) return alreadyAdopted;
  if (alreadyAdopted.turnId == candidate.turnId &&
      alreadyAdopted.state.isTerminal &&
      candidate.state.isBusy) {
    return alreadyAdopted;
  }
  return candidate.revision > alreadyAdopted.revision
      ? candidate
      : alreadyAdopted;
}

class ThreadWorkspace {
  const ThreadWorkspace({
    required this.thread,
    required this.revision,
    required this.interactions,
    required this.runtime,
    this.modelRoute,
    this.activeTurn,
    this.latestTurn,
    this.todo,
    this.activity,
    this.storage,
  });

  /// Thread 身份；由 Thread directory 重绑，不作为 mode/role/status 的事实源。
  final StudioThread thread;

  /// 当前 ConversationFeed 会话元数据的 revision。
  final int revision;

  final List<PendingInteraction> interactions;
  final ThreadRuntimeView runtime;

  /// Original selector and extension revision; available even without a live execution owner.
  final ThreadModelRouteView? modelRoute;

  /// 当前执行中的 Turn；Terminal Turn 不留在当前状态里。
  final StudioTurnView? activeTurn;

  /// 最近一次已知 Turn 事实（live turn 通知）。
  final StudioTurnView? latestTurn;

  final TimelineTodoListUpdate? todo;

  /// 后端 typed 当前活动投影；`null` 表示当前没有活动。独立于消息窗口。
  final ThreadActivityView? activity;

  /// 后端 typed 存储状态；`null` 表示没有可报告的存储事实（不是“健康”）。
  final ThreadStorageStateView? storage;

  /// 最近 Turn 事实：当前执行的 Turn 不早于已观测到的终态 Turn。
  StudioTurnView? get lastTurn => newestSessionTurn(latestTurn, activeTurn);

  ThreadWorkspace copyWith({
    StudioThread? thread,
    int? revision,
    List<PendingInteraction>? interactions,
    ThreadRuntimeView? runtime,
    Object? modelRoute = _workspaceUnset,
    Object? activeTurn = _workspaceUnset,
    Object? latestTurn = _workspaceUnset,
    Object? todo = _workspaceUnset,
    Object? activity = _workspaceUnset,
    Object? storage = _workspaceUnset,
  }) {
    return ThreadWorkspace(
      thread: thread ?? this.thread,
      revision: revision ?? this.revision,
      interactions: interactions ?? this.interactions,
      runtime: runtime ?? this.runtime,
      modelRoute: identical(modelRoute, _workspaceUnset)
          ? this.modelRoute
          : modelRoute as ThreadModelRouteView?,
      activeTurn: identical(activeTurn, _workspaceUnset)
          ? this.activeTurn
          : activeTurn as StudioTurnView?,
      latestTurn: identical(latestTurn, _workspaceUnset)
          ? this.latestTurn
          : latestTurn as StudioTurnView?,
      todo: identical(todo, _workspaceUnset)
          ? this.todo
          : todo as TimelineTodoListUpdate?,
      activity: identical(activity, _workspaceUnset)
          ? this.activity
          : activity as ThreadActivityView?,
      storage: identical(storage, _workspaceUnset)
          ? this.storage
          : storage as ThreadStorageStateView?,
    );
  }
}

const _workspaceUnset = Object();
