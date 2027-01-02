import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../../features/settings/speech_settings_navigation.dart';
import '../../l10n/studio_l10n.dart';
import 'conversation_speech_scope.dart';
import 'speech_controller.dart';

class SpeechInputControl extends StatelessWidget {
  const SpeechInputControl({
    required this.access,
    required this.owner,
    required this.onText,
    this.activity,
    super.key,
  });

  final ConversationSpeechAccess access;
  final Object owner;
  final ValueChanged<String> onText;
  final SpeechActivity? activity;

  static const double recordingWidth = 100;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final phase = activity?.phase;
    return Wrap(
      alignment: WrapAlignment.end,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (phase == SpeechPhase.recording)
          SizedBox(
            width: 32,
            child: FittedBox(
              fit: BoxFit.scaleDown,
              child: Text(
                _elapsed(activity!.seconds),
                style: Theme.of(context).textTheme.labelSmall,
              ),
            ),
          )
        else if (phase != null)
          Semantics(
            label: phase == SpeechPhase.transcribing
                ? l10n.speechTranscribing
                : l10n.speechInput,
            liveRegion: true,
            child: const Padding(
              padding: EdgeInsets.symmetric(horizontal: 2),
              child: SizedBox.square(
                dimension: 14,
                child: CircularProgressIndicator(strokeWidth: 2),
              ),
            ),
          ),
        switch (phase) {
          null => _button(
            l10n.speechInput,
            Icons.mic_none_rounded,
            () => _start(context),
            key: const ValueKey('speech-input-action'),
          ),
          SpeechPhase.recording => _button(
            l10n.speechFinish,
            Icons.check_rounded,
            _finish,
            key: const ValueKey('speech-input-action'),
          ),
          _ => _button(
            l10n.speechCancel,
            Icons.close_rounded,
            _cancel,
            key: const ValueKey('speech-input-action'),
          ),
        },
        if (phase == SpeechPhase.recording)
          _button(l10n.speechCancel, Icons.close_rounded, _cancel),
      ],
    );
  }

  String _elapsed(int seconds) =>
      '${(seconds ~/ 60).toString().padLeft(2, '0')}:'
      '${(seconds % 60).toString().padLeft(2, '0')}';

  IconButton _button(
    String tooltip,
    IconData icon,
    VoidCallback onPressed, {
    Key? key,
  }) => IconButton(
    key: key,
    tooltip: tooltip,
    onPressed: onPressed,
    padding: EdgeInsets.zero,
    constraints: const BoxConstraints.tightFor(width: 34, height: 34),
    visualDensity: VisualDensity.standard,
    icon: Icon(icon, size: 18),
  );

  void _start(BuildContext context) {
    if (!access.isVisible()) return;
    final account = access.account(readAloud: false);
    if (account == null) {
      openSpeechSettings(context, readAloud: false);
      return;
    }
    unawaited(
      access.controller.startInput(
        scope: access,
        owner: owner,
        accountId: account,
        onText: onText,
        onFailure: (failure) => access.reportFailure(failure, readAloud: false),
        isEligible: () =>
            access.isVisible() && access.account(readAloud: false) == account,
      ),
    );
  }

  void _finish() => unawaited(access.controller.finishInput(access, owner));

  void _cancel() =>
      access.controller.cancelInput(access, owner, reportFailure: true);
}
