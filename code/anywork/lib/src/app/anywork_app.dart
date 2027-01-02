import 'dart:async';
import 'dart:ui' show AppExitResponse;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import 'package:anywork_client/studio_client.dart';

import '../platform/desktop_tray_host.dart';
import '../platform/desktop_attention.dart';
import '../platform/external_url_launcher.dart';
import '../presentation/providers/settings_store.dart';
import '../features/conversation/timeline/connectors/timeline_media_connector.dart';
import '../features/update/view_models/studio_update_view_model.dart';
import '../l10n/app_localizations.dart';
import '../l10n/studio_l10n.dart';
import '../platform/error_log.dart';
import '../shared/studio_markdown.dart';
import 'routing/application_router.dart';
import 'studio_host_lifecycle.dart';
import 'desktop_attention.dart';
import 'app_graph.dart';
import 'studio_shutdown.dart';
import '../capture/flutter_content_capture.dart';
import 'theme/material3_theme.dart';
import 'routing/app_route.dart';

class AnyworkApp extends ConsumerStatefulWidget {
  const AnyworkApp({
    super.key,
    this.enableDesktopHost = false,
    this.enableDesktopTray = false,
    this.enableContentCapture = false,
  });

  /// Desktop production installs native lifecycle, tray and exit coordination
  /// outside the shared app body. UI tests keep the host off.
  final bool enableDesktopHost;

  /// Release and demo entrypoints enable the Windows tray; widget tests
  /// keep it off because they do not run the native host.
  final bool enableDesktopTray;

  /// Optional capture boundary above Router/Overlay. Debug-only capture
  /// registers the VM extension separately.
  final bool enableContentCapture;

  @override
  ConsumerState<AnyworkApp> createState() => _AnyworkAppState();
}

class _AnyworkAppState extends ConsumerState<AnyworkApp> {
  late final GoRouter _router;
  late final AppGraph _graph;

  @override
  void initState() {
    super.initState();
    _graph = ref.read(appGraphProvider);
    unawaited(_graph.initialize());
    _router = createApplicationRouter();
    _router.routerDelegate.addListener(_syncConversationRoute);
  }

  void _syncConversationRoute() {
    if (_router.routerDelegate.currentConfiguration.isEmpty) return;
    final state = _router.routerDelegate.state;
    _graph.client.selection.beginNavigation();
    _graph.setConversationPageVisible(state.name == StudioRoute.name);
  }

  @override
  void dispose() {
    _router.routerDelegate.removeListener(_syncConversationRoute);
    _graph.setConversationPageVisible(false);
    _router.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final language = ref.watch(
      settingsStoreProvider.select(
        (state) => state.canonical?.general.language ?? UiLanguage.system,
      ),
    );
    final body = AnyworkAppBody(
      router: _router,
      language: language,
      enableContentCapture: widget.enableContentCapture,
      markdownPolicy: StudioMarkdownPolicy(
        isSafeLink: (url) => safeExternalWebUrl(url) != null,
        onLink: (ctx, raw) => openSafeExternalWebUrl(
          ctx,
          ref.read(externalUrlLauncherProvider),
          raw,
        ),
        imageBuilder: (_, url) => TimelineRemoteImageConnector(url: url),
      ),
      wrapOverlay: (child) => DesktopTrayHost(
        enabled: widget.enableDesktopTray,
        child: StudioShutdownOverlay(child: child),
      ),
    );
    final initialized = _EagerInitialization(child: body);
    if (!widget.enableDesktopHost) {
      return initialized;
    }
    return StudioLifecycleCoordinator(child: initialized);
  }
}

class AnyworkAppBody extends StatelessWidget {
  const AnyworkAppBody({
    required this.router,
    required this.language,
    required this.wrapOverlay,
    this.enableContentCapture = false,
    this.markdownPolicy,
    super.key,
  });

  final GoRouter router;
  final UiLanguage language;
  final Widget Function(Widget child) wrapOverlay;
  final bool enableContentCapture;
  final StudioMarkdownPolicy? markdownPolicy;

  @override
  Widget build(BuildContext context) {
    return MaterialApp.router(
      onGenerateTitle: (context) => context.l10n.appTitle,
      debugShowCheckedModeBanner: false,
      theme: pureStudioTheme(),
      themeMode: ThemeMode.light,
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      locale: switch (language) {
        UiLanguage.system => null,
        UiLanguage.zh => const Locale('zh'),
        UiLanguage.en => const Locale('en'),
      },
      routerConfig: router,
      restorationScopeId: 'anywork-app',
      builder: (context, child) {
        final themed = Theme(
          data: pureStudioTheme(locale: Localizations.localeOf(context)),
          child: StudioMarkdownScope(
            policy: markdownPolicy ?? const StudioMarkdownPolicy.readOnly(),
            child: wrapOverlay(child ?? const SizedBox()),
          ),
        );
        if (!enableContentCapture) return themed;
        return RepaintBoundary(key: flutterContentCaptureKey, child: themed);
      },
    );
  }
}

class StudioLifecycleCoordinator extends ConsumerStatefulWidget {
  const StudioLifecycleCoordinator({
    required this.child,
    this.shutdown,
    super.key,
  });

  final Widget child;
  final Future<void> Function()? shutdown;

  @override
  ConsumerState<StudioLifecycleCoordinator> createState() =>
      _StudioLifecycleCoordinatorState();
}

class _StudioLifecycleCoordinatorState
    extends ConsumerState<StudioLifecycleCoordinator>
    with WidgetsBindingObserver {
  late final StudioTransport _api;
  late final StudioShutdownProgressState _shutdownProgress;
  late final StudioExitCoordinator _coordinator;
  late final AppGraph _graph;
  DesktopAttentionBinding? _desktopAttention;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    // dispose 后 ConsumerState.ref 不可再用，关机依赖必须在挂载期间取得。
    _api = ref.read(appGraphProvider).client.transport;
    _shutdownProgress = ref.read(studioShutdownProgressStateProvider.notifier);
    final graph = ref.read(appGraphProvider);
    _graph = graph;
    if (supportsDesktopAttention) {
      _desktopAttention = DesktopAttentionBinding(
        graph.client,
        DesktopAttentionController(
          playAlert: playDesktopAlert,
          setWakelock: setDesktopWakelock,
          onError: _logDesktopAttentionError,
        ),
      );
    }
    final lifecycle = WidgetsBinding.instance.lifecycleState;
    graph.setHostVisible(
      lifecycle != AppLifecycleState.hidden &&
          lifecycle != AppLifecycleState.paused &&
          lifecycle != AppLifecycleState.detached,
    );
    _coordinator = StudioExitCoordinator(
      _api,
      // dispose 之后 overlay 与 account container 均已销毁：不再向已销毁的
      // progress notifier 写状态。
      (progress) {
        if (mounted) _shutdownProgress.update(progress);
      },
      onFailure: (report) {
        if (mounted) _shutdownProgress.fail(report);
      },
      onBeginExit: (version, restart) {
        unawaited(_desktopAttention?.close());
        if (mounted) _shutdownProgress.beginExit(version, restart);
      },
      shutdownOverride: widget.shutdown,
      flushDraft: graph.client.drafts.startDraft.flushForExit,
      closeClient: (budget) async {
        final reports = await Future.wait<CloseReport?>([
          graph.close(budget: budget),
          if (_desktopAttention case final attention?)
            attention.close().then<CloseReport?>((_) => null),
        ]);
        return reports.first!;
      },
      closeRoot: graph.closeLifecycleRoot,
      onDetachedCleanup: () {
        unawaited(_desktopAttention?.close());
        graph.timeline.detachDisplayForExit();
      },
    );
    // 安装 native -> Dart 退出回调，并提前把 canonical 日志目录交给 native。
    StudioExitCoordinator.install(_coordinator);
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) {
      _graph.setHostVisible(true);
      _desktopAttention?.retryFailedObservation();
    } else if (state == AppLifecycleState.hidden ||
        state == AppLifecycleState.paused ||
        state == AppLifecycleState.detached) {
      _graph.setHostVisible(false);
    }
    // 隐藏到托盘会进入 hidden/inactive，而不是 detached：只有真实 engine
    // detach 才进入退出协调器，隐藏不会取消正在运行的 Turn、工具或保存。
    if (state == AppLifecycleState.detached) {
      _graph.timeline.detachDisplayForExit();
      unawaited(StudioExitCoordinator.requestExit().catchError(_logExitError));
    }
  }

  @override
  Future<AppExitResponse> didRequestAppExit() async {
    // 与托盘退出同一协调器：arm native deadline，执行有界清理并结束本实例。
    await StudioExitCoordinator.requestExit().catchError(_logExitError);
    return AppExitResponse.exit;
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    unawaited(_desktopAttention?.close());
    // 卸载兜底：此时 overlay 与 account container 均已销毁，只执行关机；协调器
    // 通过共享 future 复用同一次收束，且不会再向已销毁的 progress notifier 写状态。
    unawaited(StudioExitCoordinator.requestExit().catchError(_logExitError));
    super.dispose();
  }

  void _logDesktopAttentionError(
    String stage,
    Object error,
    StackTrace stackTrace,
  ) {
    recordDartError(
      error,
      stackTrace,
      stage: 'desktop-attention-$stage',
      correlationId: newStudioCorrelationId(),
    );
  }

  void _logExitError(Object error, StackTrace stackTrace) {
    // 退出路径的异常不静默丢弃：cause/stack 经 canonical 诊断日志（含 system temp /
    // stderr 兜底）记录，并带 stage 与 correlation；只记录允许的诊断字段，绝不把
    // 任意正文当作 wire 安全消息。native 硬期限仍会兜底结束本进程。
    debugPrint('studio_exit_unhandled=$error\n$stackTrace');
    recordDartError(
      error,
      stackTrace,
      stage: 'exit-unhandled',
      correlationId: newStudioCorrelationId(),
    );
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class _EagerInitialization extends ConsumerWidget {
  const _EagerInitialization({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref.watch(studioUpdateViewModelProvider);
    return child;
  }
}
