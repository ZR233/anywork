import 'dart:async';

import 'package:anywork_client/studio_client.dart'
    show
        CloseReport,
        DartResourceCloseResult,
        StudioTransport,
        UnresolvedResource;
import 'package:anywork_client/lifecycle.dart' show ClientCloseBudget;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../domain/models/studio_models.dart';
import '../l10n/app_localizations.dart';
import '../l10n/studio_l10n.dart';
import '../platform/error_log.dart';
import '../shared/studio_driver_state.dart';

part 'studio_shutdown.g.dart';

class StudioShutdownView {
  const StudioShutdownView({
    this.progress,
    this.failure,
    this.updateVersion,
    this.restart = false,
  });

  final StudioShutdownProgress? progress;
  final StudioExitReport? failure;
  final String? updateVersion;
  final bool restart;
}

/// 当前关机进度或失败状态；两者均为空表示未在关机。
@Riverpod(keepAlive: true)
class StudioShutdownProgressState extends _$StudioShutdownProgressState {
  @override
  StudioShutdownView build() => const StudioShutdownView();

  void update(StudioShutdownProgress progress) => state = StudioShutdownView(
    progress: progress,
    failure: state.failure,
    updateVersion: state.updateVersion,
    restart: state.restart,
  );

  void fail(StudioExitReport report) => state = StudioShutdownView(
    failure: report,
    updateVersion: state.updateVersion,
    restart: state.restart,
  );

  void beginExit(String? version, bool restart) {
    state = StudioShutdownView(
      progress: const StoppingSubscriptionsProgress(),
      updateVersion: version,
      restart: restart,
    );
  }
}

/// 关闭 runtime：在同一个绝对预算内**并发**收束 Dart 拥有的外部 owner（产品/Thread 流与
/// 关机进度流两组独立取消同时发起、同时观察），把各 stage 的真实 ACK / typed 失败累积为
/// issue；随后把这些 issue 作为本次关闭的最终成功前置条件，连同扣除实际耗时后的剩余预算
/// 一并交给 runtime 单编排。两组取消共用同一 Stopwatch 与 native 首次剩余期限，绝不串行
/// 占用彼此预算；也绝不在 runtime 返回后再取消进度、事后把外部 Degraded 合并进已释锁的
/// Clean。所有独立取消都在 Rust finalizer 之前完整收敛，真实失败统一并入 externalIssues。
///
/// 返回 runtime 的 typed 报告；只有真实 `Clean` 才发布 `Stopped`，degraded 与超时都不得
/// 伪造终态。订阅创建/取消都有界：同步失败、取消错误或进度流错误都只累积为独立诊断，
/// 绝不覆盖可靠的 runtime 报告，也绝不挂起退出。
Future<StudioExitReport> runStudioShutdown(
  StudioTransport api,
  void Function(StudioShutdownProgress progress) onProgress, {
  required int remainingMs,
  StudioExitIntent intent = StudioExitIntent.exit,
  String? updateVersion,
  Future<void>? Function()? flushDraft,
  Future<CloseReport> Function(ClientCloseBudget budget)? closeClient,
  Future<CloseReport> Function(ClientCloseBudget budget)? closeRoot,
}) async {
  // 同一实例贯穿各作用域和最终报告；等待耗尽不取消原任务。
  final budget = ClientCloseBudget(Duration(milliseconds: remainingMs));
  // Dart 拥有的外部 owner 与进度通道上的独立错误：累积后作为关闭的最终成功前置条件，
  // 随请求交给 runtime 单编排，绝不事后并入已释锁的 Clean。
  final issues = <StudioShutdownIssue>[];
  final unresolved = <UnresolvedResource>[];
  void publish(StudioShutdownProgress progress) {
    if (progress.phase == StudioShutdownPhase.stopped) {
      // 缓冲终态：只有协调器在完整关闭报告（含 Dart 订阅 / 诊断收尾）确认可靠后才发布。
      return;
    }
    onProgress(progress);
    StudioDriverState.publishShutdownProgress(progress);
  }

  void recordProgressError(Object error, StackTrace stackTrace, String stage) {
    // 无 runtime（尚未安装）：不存在可观察的进度资源，跳过而不是伪造失败。
    if (error is StudioFailure &&
        error.code == StudioFailureCode.notInitialized) {
      return;
    }
    // 同一次错误只生成一次 correlation：report issue 与同步诊断共用同一编号。
    final correlationId = _correlationOf(error);
    issues.add(_progressIssue(error, correlationId));
    recordDartError(
      error,
      stackTrace,
      stage: stage,
      correlationId: correlationId,
    );
  }

  // 草稿编辑在退出请求时冻结，最后一次保存仍需要可写的桥接通道。
  try {
    final pending = flushDraft?.call();
    if (pending != null) await pending.timeout(budget.remaining);
  } catch (error, stackTrace) {
    final correlationId = _correlationOf(error);
    issues.add(
      StudioShutdownIssue(
        stage: 'draft-flush',
        code: error is TimeoutException ? 'shutdownTimeout' : 'draftSaveFailed',
        message: 'The new session draft could not be saved before shutdown.',
        retryable: false,
        correlationId: correlationId,
      ),
    );
    recordDartError(
      error,
      stackTrace,
      stage: 'draft-flush',
      correlationId: correlationId,
    );
  }
  api.sealForShutdown();
  // 本地受控进度：bridge 关机进度流在 runtime 收束前即被取消，故不依赖它仍存活；终态
  // `Stopped` 只由协调器在可靠 Clean 之后发布。
  publish(const StoppingSubscriptionsProgress());
  // The frozen exit intent reaches Rust before any Dart owner starts cleanup.
  StudioUpdateHandoff earlyHandoff = const NoStudioUpdateHandoff();
  try {
    earlyHandoff = await api.beginRuntimeExit(
      remainingMs: _remainingBudget(budget),
      intent: intent,
      updateVersion: updateVersion,
    );
  } on Object catch (error, stackTrace) {
    final recorded = api.recordedBeginExitIssue(error);
    if (recorded != null) {
      issues.add(recorded);
    } else {
      final correlationId = _correlationOf(error);
      issues.add(_beginExitIssue(error, correlationId));
      recordDartError(
        error,
        stackTrace,
        stage: 'exit-seal',
        correlationId: correlationId,
      );
    }
  }
  // Seal the application owner at entry. It joins the same deadline before the
  // Rust finalizer decides Clean; account disposal has no role in cleanup.
  final clientClosing = closeClient == null
      ? null
      : Future<CloseReport>.sync(() => closeClient(budget));
  String? clientTimeoutCorrelation;
  // A late result cannot change a finalizer request already sent, but its real
  // failures still belong to the retained owner and must remain diagnosable.
  clientClosing?.then<void>(
    (report) {
      if (clientTimeoutCorrelation case final correlationId?) {
        _recordLateCloseReport(report, 'client-close-late', correlationId);
      }
    },
    onError: (Object error, StackTrace stack) {
      if (clientTimeoutCorrelation case final correlationId?) {
        recordDartError(
          error,
          stack,
          stage: 'client-close-late',
          correlationId: correlationId,
        );
      }
    },
  );

  // 订阅创建的同步 throw 也不能阻止应用退出。
  StreamSubscription<StudioShutdownProgress>? subscription;
  try {
    subscription = api.subscribeShutdownProgress().listen(
      publish,
      onError: (Object error, StackTrace stackTrace) {
        // 进度流错误是诊断，不得取消本次应用退出；累积 Object 与堆栈后继续。
        recordProgressError(error, stackTrace, 'progress');
      },
    );
  } on Object catch (error, stackTrace) {
    recordProgressError(error, stackTrace, 'progress-subscribe');
  }

  // 并发收束两组 Dart 独立 owner：产品/Thread 注册表（内部同一 registry、single owned
  // cancel future、Future.wait 并发）与关机进度流（本地受控进度 owner）各自发起并观察，
  // 绝不串行占用彼此预算。两行调用都在首个 await 之前同步发起各自 cancel，因此这里只是
  // 完整等待两者收敛，等待顺序不改变并发关系；两实现内部都已把失败收敛为 typed issue
  // （不抛出），不会互相遮蔽，也不引入 unhandled error。
  final progressIssues = <StudioShutdownIssue>[];
  Future<DartResourceCloseResult> joinTransportClose(
    String stage,
    Future<DartResourceCloseResult> Function() start,
  ) async {
    try {
      return await Future<DartResourceCloseResult>.sync(start)
          .timeout(budget.remaining);
    } catch (error, stack) {
      final correlationId = _correlationOf(error);
      issues.add(
        StudioShutdownIssue(
          stage: stage,
          code: error is TimeoutException ? 'timeout' : 'cleanupFailed',
          message: 'Dart resource cleanup did not confirm',
          retryable: true,
          correlationId: correlationId,
        ),
      );
      recordDartError(error, stack, stage: stage, correlationId: correlationId);
      return DartResourceCloseResult();
    }
  }

  final dartSubscriptionCancel = joinTransportClose(
    'subscriptions',
    () => api.cancelDartSubscriptions(budget: budget),
  );
  final progressCancel = _cancelBounded(
    subscription,
    progressIssues,
    budget.remaining,
  );
  final progressOwnerCancel = joinTransportClose(
    'progress-owner',
    () => api.closeShutdownProgress(budget: budget),
  );
  // 在 Rust finalizer 之前完整提交两组外部 issue：先并净产品/Thread 注册表的真实 ACK /
  // typed 失败，再并入进度流的真实失败（含正在返回的 error），绝不在 return 之后再合并。
  final contentResult = await dartSubscriptionCancel;
  issues.addAll(contentResult.issues);
  unresolved.addAll(contentResult.resources.unresolved);
  await progressCancel;
  issues.addAll(progressIssues);
  final progressResult = await progressOwnerCancel;
  issues.addAll(progressResult.issues);
  unresolved.addAll(progressResult.resources.unresolved);
  if (clientClosing != null) {
    try {
      final report = await clientClosing.timeout(budget.remaining);
      unresolved.addAll(report.unresolved);
    } catch (error, stack) {
      final correlationId = _correlationOf(error);
      if (error is TimeoutException) clientTimeoutCorrelation = correlationId;
      issues.add(
        StudioShutdownIssue(
          stage: 'client',
          code: 'cleanupFailed',
          message: 'client cleanup did not confirm',
          retryable: false,
          correlationId: correlationId,
        ),
      );
      recordDartError(
        error,
        stack,
        stage: 'client-close',
        correlationId: correlationId,
      );
    }
  }

  // The root is closed only after the independent content/progress and app
  // stages have settled or reported unresolved. Its report is still a native
  // finalizer prerequisite, never an after-the-fact correction of Clean.
  if (closeRoot != null) {
    String? rootTimeoutCorrelation;
    final rootClosing = Future<CloseReport>.sync(() => closeRoot(budget));
    rootClosing.then<void>(
      (report) {
        if (rootTimeoutCorrelation case final correlationId?) {
          _recordLateCloseReport(
            report,
            'lifecycle-root-close-late',
            correlationId,
          );
        }
      },
      onError: (Object error, StackTrace stack) {
        if (rootTimeoutCorrelation case final correlationId?) {
          recordDartError(
            error,
            stack,
            stage: 'lifecycle-root-close-late',
            correlationId: correlationId,
          );
        }
      },
    );
    try {
      final report = await rootClosing.timeout(budget.remaining);
      unresolved.addAll(report.unresolved);
    } catch (error, stack) {
      final correlationId = _correlationOf(error);
      if (error is TimeoutException) rootTimeoutCorrelation = correlationId;
      issues.add(
        StudioShutdownIssue(
          stage: 'lifecycle-root',
          code: 'cleanupFailed',
          message: 'lifecycle root cleanup did not confirm',
          retryable: false,
          correlationId: correlationId,
        ),
      );
      recordDartError(
        error,
        stack,
        stage: 'lifecycle-root-close',
        correlationId: correlationId,
      );
    }
  }
  for (final resource in CloseReport(unresolved: unresolved).unresolved) {
    final reason = resource.reason;
    final correlationId = _correlationOf(reason);
    final failedStages = resource.stages.where((stage) => stage.error != null);
    final pending =
        failedStages.isEmpty && resource.stages.any((stage) => stage.pending);
    issues.add(
      StudioShutdownIssue(
        stage: 'subscriptions',
        code: switch (reason) {
          StudioFailure(:final code) => code.name,
          TimeoutException() => 'timeout',
          _ => pending ? 'timeout' : 'cancelFailed',
        },
        message: 'a Dart-owned resource has not confirmed cleanup',
        retryable: true,
        correlationId: correlationId,
      ),
    );
    recordDartError(
      reason,
      failedStages.firstOrNull?.stackTrace,
      stage: 'client-close',
      correlationId: correlationId,
    );
  }

  // 即使 Dart 取消已耗尽预算，也必须立即向已初始化的 runtime 广播封闭请求
  // （remainingMs=0，原生 hard deadline 照常），绝不整段跳过。全部外部 issue 作为同一
  // 编排的前置条件传入，仅消费返回的 BridgeShutdownReport。
  final result = await api.shutdownRuntime(
    remainingMs: _remainingBudget(budget),
    externalIssues: List<StudioShutdownIssue>.unmodifiable(issues),
    externalDartResourcesReported: closeClient != null && closeRoot != null,
  );
  if (result.updateHandoff is! NoStudioUpdateHandoff) return result;
  return StudioExitReport(
    shutdown: result.shutdown,
    updateHandoff: earlyHandoff is NoStudioUpdateHandoff
        ? api.observedUpdateHandoff
        : earlyHandoff,
  );
}

/// 从本次预算里扣除某阶段已消耗的真实单调耗时；预算耗尽返回 0。
int _remainingBudget(ClientCloseBudget budget) =>
    budget.remaining.inMilliseconds;

void _recordLateCloseReport(
  CloseReport report,
  String stage,
  String correlationId,
) {
  for (final resource in report.unresolved) {
    recordDartError(
      resource.reason,
      resource.stages
          .where((stage) => stage.error != null)
          .firstOrNull
          ?.stackTrace,
      stage: stage,
      correlationId: correlationId,
    );
  }
}

StudioShutdownIssue _progressIssue(Object error, String correlationId) {
  return StudioShutdownIssue(
    stage: 'progress',
    code: switch (error) {
      StudioFailure(:final code) => code.name,
      _ => 'progressError',
    },
    // 只保留允许诊断字段：typed 失败沿用桥消息，其它一律用固定安全文案，绝不把
    // 任意 error.toString() 当作 wire 安全 message。
    message: switch (error) {
      StudioFailure(:final message) => message,
      _ => 'studio shutdown progress stream failed',
    },
    retryable: true,
    correlationId: correlationId,
  );
}

/// 早期退出封闭失败的 typed external issue：真实 code，固定安全文案（绝不把任意
/// error.toString() 当 wire 消息），保留非空 correlation 以便与同步诊断 / 桥诊断关联。
StudioShutdownIssue _beginExitIssue(Object error, String correlationId) {
  return StudioShutdownIssue(
    stage: 'exit-seal',
    code: switch (error) {
      StudioFailure(:final code) => code.name,
      TimeoutException() => 'timeout',
      _ => 'exitSealFailed',
    },
    message: 'studio runtime early exit seal did not confirm',
    retryable: false,
    correlationId: correlationId,
  );
}

String _correlationOf(Object error) =>
    error is StudioFailure && error.correlationId.isNotEmpty
    ? error.correlationId
    : newStudioCorrelationId();

/// 取消订阅有界；取消失败只累积为诊断，不抛错覆盖报告。
Future<void> _cancelBounded(
  StreamSubscription<StudioShutdownProgress>? subscription,
  List<StudioShutdownIssue> issues,
  Duration bound,
) async {
  if (subscription == null) return;
  // 取消有界。绝不使用 `onTimeout: () => timedOut = true` 这类返回 `bool` 的箭头闭包：
  // `Future<void>` 的 `onTimeout` 运行时被具体化为 `(() => Future<Null>?)?`，返回 `bool`
  // 的闭包会在真实运行时抛 `TypeError`（静态 analyze 不报），从而把成功/超时的取消都变成
  // 伪故障。改为让 `.timeout` 超时时抛 `TimeoutException` 并单独捕获：成功 cancel 不伪报
  // Degraded，真实超时保留强 owner（进度 owner 仍在 registry 直到真正 ACK）并如实上报
  // timeout issue，绝不吞故障或退化成无界等待。
  var timedOut = false;
  try {
    // Dart 侧 stream 取消挂住时 `.timeout` 抛 TimeoutException，单独识别为真实超时。
    await subscription.cancel().timeout(bound);
  } on TimeoutException {
    timedOut = true;
  } on Object catch (error, stackTrace) {
    // 同一次错误只生成一次 correlation：report issue 与同步诊断共用同一编号。
    final correlationId = _correlationOf(error);
    issues.add(
      StudioShutdownIssue(
        stage: 'progress',
        code: 'cancelFailed',
        message: 'studio shutdown progress subscription did not cancel',
        retryable: true,
        correlationId: correlationId,
      ),
    );
    recordDartError(
      error,
      stackTrace,
      stage: 'progress-cancel',
      correlationId: correlationId,
    );
  }
  if (timedOut) {
    // 隐藏超时会把关闭误报 Clean；这里是真实 issue，保存事实保持原样。
    final correlationId = newStudioCorrelationId();
    issues.add(
      StudioShutdownIssue(
        stage: 'progress',
        code: 'timeout',
        message: 'studio shutdown progress subscription cancel timed out',
        retryable: false,
        correlationId: correlationId,
      ),
    );
    // 同一 correlation 的脱敏同步诊断：报告侧用固定安全文案，绝不泄露正文。
    recordDartError(
      TimeoutException(
        'studio shutdown progress subscription cancel timed out',
      ),
      null,
      stage: 'progress-cancel',
      correlationId: correlationId,
    );
  }
}

/// 关机页面：替换 Router 子树，让被覆盖、暂停观察的页面也真实卸载并释放展示 lease。
/// 应用 owner 与退出协调器仍位于 Router 之外，持续收束资源并展示进度。
class StudioShutdownOverlay extends ConsumerWidget {
  const StudioShutdownOverlay({required this.child, super.key});

  final Widget child;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final shutdown = ref.watch(studioShutdownProgressStateProvider);
    final failure = shutdown.failure;
    if (shutdown.progress == null && failure == null) return child;
    return ColoredBox(
      color: Theme.of(context).colorScheme.surface,
      child: Center(
        child: failure != null
            ? _ShutdownFailureCard(
                report: failure,
                updateVersion: shutdown.updateVersion,
              )
            : _ShutdownProgressCard(
                progress: shutdown.progress!,
                updateVersion: shutdown.updateVersion,
                restart: shutdown.restart,
              ),
      ),
    );
  }
}

class _ShutdownFailureCard extends StatelessWidget {
  const _ShutdownFailureCard({required this.report, this.updateVersion});

  final StudioExitReport report;
  final String? updateVersion;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final handoffMessage = switch (report.updateHandoff) {
      FailedStudioUpdateHandoff(code: 'installerOutcomeUnknown') =>
        l10n.shutdownUpdateHandoffUnknown(
          updateVersion ?? l10n.shutdownUpdateVersionUnknown,
        ),
      FailedStudioUpdateHandoff(:final code) =>
        l10n.shutdownUpdateHandoffFailed(
          updateVersion ?? l10n.shutdownUpdateVersionUnknown,
          switch (code) {
            'updateNotReady' => l10n.shutdownUpdateNotReady,
            'deadlineExceeded' => l10n.shutdownUpdateHandoffTimedOut,
            _ => l10n.shutdownUpdateInstallerLaunchFailed,
          },
        ),
      LaunchedStudioUpdateHandoff(:final version) =>
        l10n.shutdownUpdateInstallerWaiting(version),
      NoStudioUpdateHandoff() => null,
    };
    final shutdown = report.shutdown;
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              l10n.shutdownFinalizing,
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 12),
            ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 440),
              child: Text(
                [
                  if (!shutdown.allowsCleanExit)
                    shutdown.issues.firstOrNull?.message ??
                        l10n.shutdownIncomplete,
                  ?handoffMessage,
                ].join('\n\n'),
              ),
            ),
            const SizedBox(height: 12),
            Text(
              l10n.shutdownFinalizingHint,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ],
        ),
      ),
    );
  }
}

class _ShutdownProgressCard extends StatelessWidget {
  const _ShutdownProgressCard({
    required this.progress,
    this.updateVersion,
    this.restart = false,
  });

  final StudioShutdownProgress progress;
  final String? updateVersion;
  final bool restart;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Card(
      key: const ValueKey('studio-shutdown-overlay'),
      elevation: 6,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 28, vertical: 22),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                const SizedBox(
                  width: 20,
                  height: 20,
                  child: CircularProgressIndicator(strokeWidth: 2.4),
                ),
                const SizedBox(width: 12),
                Text(
                  updateVersion == null
                      ? l10n.shutdownTitle
                      : l10n.shutdownUpdateTitle(updateVersion!),
                  style: Theme.of(context).textTheme.titleMedium
                      ?.copyWith(fontWeight: FontWeight.w700),
                ),
              ],
            ),
            const SizedBox(height: 14),
            Text(
              updateVersion == null
                  ? shutdownPhaseLabel(l10n, progress)
                  : l10n.shutdownUpdateSaving,
              style: Theme.of(context).textTheme.bodyMedium,
            ),
            if (updateVersion != null && restart) ...[
              const SizedBox(height: 10),
              Text(l10n.shutdownUpdateRestartHint),
            ],
            // 关闭是并发收束，进度事件不再按串行阶段 ordinal 单调递增；不显示内部阶段
            // 序号（既不真实也不代表完成比例），只展示当前正在收束的真实内容。
          ],
        ),
      ),
    );
  }
}

String shutdownPhaseLabel(
  AppLocalizations l10n,
  StudioShutdownProgress progress,
) {
  final String label = switch (progress.phase) {
    StudioShutdownPhase.stoppingSubscriptions =>
      l10n.shutdownPhaseStoppingSubscriptions,
    StudioShutdownPhase.cancellingTurns => l10n.shutdownPhaseCancellingTurns,
    StudioShutdownPhase.flushingPersistence =>
      l10n.shutdownPhaseFlushingPersistence,
    StudioShutdownPhase.stoppingAgents => l10n.shutdownPhaseStoppingAgents,
    StudioShutdownPhase.stoppingMcp => l10n.shutdownPhaseStoppingMcp,
    StudioShutdownPhase.stoppingLsp => l10n.shutdownPhaseStoppingLsp,
    StudioShutdownPhase.stopped => l10n.shutdownPhaseStopped,
  };
  if (progress case FlushingPersistenceProgress(:final pendingCommits)
      when pendingCommits > 0) {
    return '$label（${l10n.shutdownPendingCommits(pendingCommits)}）';
  }
  return label;
}
