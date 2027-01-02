import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../features/settings/accounts/account_setup.dart';
import '../../features/settings/speech_settings_navigation.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/settings_store.dart';
import '../../presentation/providers/speech.dart';
import '../composer_notice.dart';
import 'speech_controller.dart';

final _speechAccountsProvider = Provider.autoDispose((ref) {
  final settings = ref.watch(
    settingsStoreProvider.select((state) => state.canonical?.general),
  );
  final input = settings?.speechInputAccountId;
  final output = settings?.readAloudAccountId;
  return (
    input:
        settings?.speechInputOptions.any((item) => item.accountId == input) ==
            true
        ? input
        : null,
    output:
        settings?.readAloudOptions.any((item) => item.accountId == output) ==
            true
        ? output
        : null,
  );
});

/// One visible workspace, not one timeline row. A virtualized row can detach
/// and return without interrupting playback or inheriting another row's state.
class ConversationSpeechScope extends ConsumerStatefulWidget {
  const ConversationSpeechScope({
    required this.child,
    this.isCurrent,
    super.key,
  });

  final Widget child;
  final bool Function()? isCurrent;

  static ConversationSpeechAccess? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<_SpeechScope>()?.access;

  @override
  ConsumerState<ConversationSpeechScope> createState() =>
      _ConversationSpeechScopeState();
}

class _ConversationSpeechScopeState
    extends ConsumerState<ConversationSpeechScope>
    with ComposerNotice<ConversationSpeechScope> {
  late final _controller = ref.read(speechControllerProvider.notifier);
  late final _access = ConversationSpeechAccess._(
    controller: _controller,
    isVisible: _isVisible,
    account: _account,
    reportFailure: _reportFailure,
  );
  late final AppLifecycleListener _lifecycle;
  bool _visible = true;

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(onHide: _retire);
  }

  @override
  Widget build(BuildContext context) {
    ref.listen(_speechAccountsProvider, (_, accounts) {
      _controller.reconcileAccounts(
        _access,
        input: accounts.input,
        output: accounts.output,
      );
    });
    return _SpeechScope(access: _access, child: widget.child);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _visible = ModalRoute.isCurrentOf(context) ?? true;
    if (!_visible) _retire();
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    _retire();
    super.dispose();
  }

  void _retire() {
    _controller.retireScope(_access);
    retireComposerNotice();
  }

  bool _isVisible() =>
      mounted && _visible && (widget.isCurrent?.call() ?? true);

  String? _account({required bool readAloud}) {
    final accounts = ref.read(_speechAccountsProvider);
    return readAloud ? accounts.output : accounts.input;
  }

  void _reportFailure(SpeechFailure failure, {required bool readAloud}) {
    if (!_isVisible()) return;
    final l10n = context.l10n;
    retireComposerNotice();
    final message = switch (failure) {
      SpeechFailure.microphone => l10n.speechMicrophoneError,
      SpeechFailure.playback => l10n.speechPlaybackError,
      SpeechFailure.empty => l10n.speechEmptyError,
      SpeechFailure.limit => l10n.speechLimitError,
      SpeechFailure.authentication => l10n.speechAuthenticationError,
      SpeechFailure.payment => l10n.speechPaymentError,
      SpeechFailure.rateLimited => l10n.speechRateLimitError,
      SpeechFailure.unavailable => l10n.speechUnavailableError,
      SpeechFailure.network => l10n.speechNetworkError,
    };
    final account = _account(readAloud: readAloud);
    final action = switch (failure) {
      SpeechFailure.authentication when account != null => (
        label: l10n.setupFixAccount,
        onPressed: () {
          if (_isVisible() && _account(readAloud: readAloud) == account) {
            unawaited(openAccountSetup(context, accountId: account));
          }
        },
      ),
      SpeechFailure.payment || SpeechFailure.unavailable => (
        label: l10n.setupReselectModel,
        onPressed: () {
          if (_isVisible()) openSpeechSettings(context, readAloud: readAloud);
        },
      ),
      _ => null,
    };
    showComposerNotice(message, action: action);
  }
}

class ConversationSpeechAccess {
  const ConversationSpeechAccess._({
    required this.controller,
    required this.isVisible,
    required this.account,
    required this.reportFailure,
  });

  final SpeechController controller;
  final bool Function() isVisible;
  final String? Function({required bool readAloud}) account;
  final void Function(SpeechFailure, {required bool readAloud}) reportFailure;
}

class _SpeechScope extends InheritedWidget {
  const _SpeechScope({required this.access, required super.child});

  final ConversationSpeechAccess access;

  @override
  bool updateShouldNotify(_SpeechScope oldWidget) => access != oldWidget.access;
}
