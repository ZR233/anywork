import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:intl/intl.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/speech/conversation_speech_scope.dart';
import '../../../../shared/speech/speech_controller.dart';
import '../../../../shared/studio_copy_button.dart';
import '../../../settings/speech_settings_navigation.dart';
import 'timeline_reasoning_view.dart';

/// Keep the pointer inside one region while moving from prose to its actions.
class MessageActions extends StatefulWidget {
  const MessageActions({
    super.key,
    required this.child,
    required this.buttonKey,
    required this.text,
    this.completedAt,
    this.trailing = false,
    this.tooltip,
    this.readAloudText,
    this.readAloudId,
  });

  final Widget child;
  final Key buttonKey;
  final String text;
  final DateTime? completedAt;
  final bool trailing;
  final String? tooltip;
  final String? readAloudText;
  final Object? readAloudId;

  @override
  State<MessageActions> createState() => _MessageActionsState();
}

class _MessageActionsState extends State<MessageActions> {
  bool _hovered = false;
  bool _focused = false;

  @override
  Widget build(BuildContext context) {
    final speech = widget.readAloudText?.trim().isNotEmpty == true
        ? ConversationSpeechScope.maybeOf(context)
        : null;
    if (speech == null) return _buildActions(context);
    return Consumer(
      builder: (context, ref, _) {
        final owner = widget.readAloudId ?? widget.buttonKey;
        final phase = ref.watch(
          speechControllerProvider.select(
            (activity) => activity?.scope == speech && activity?.owner == owner
                ? activity?.phase
                : null,
          ),
        );
        final inputActive = ref.watch(
          speechControllerProvider.select(
            (activity) => activity?.input == true,
          ),
        );
        return _buildActions(
          context,
          reading: phase != null,
          readAction: _readAction(context, speech, owner, phase, inputActive),
        );
      },
    );
  }

  Widget _buildActions(
    BuildContext context, {
    bool reading = false,
    Widget? readAction,
  }) {
    final visible = _hovered || _focused || reading;
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: widget.trailing
            ? CrossAxisAlignment.end
            : CrossAxisAlignment.stretch,
        children: [
          widget.child,
          const SizedBox(height: 2),
          Focus(
            canRequestFocus: false,
            onFocusChange: (value) => setState(() => _focused = value),
            child: IgnorePointer(
              ignoring: !visible,
              child: AnimatedOpacity(
                duration: const Duration(milliseconds: 120),
                opacity: visible ? 1 : 0,
                alwaysIncludeSemantics: true,
                child: Wrap(
                  alignment: widget.trailing
                      ? WrapAlignment.end
                      : WrapAlignment.start,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: 4,
                  children: [
                    StudioCopyIconButton(
                      buttonKey: widget.buttonKey,
                      text: widget.text,
                      tooltip:
                          widget.tooltip ??
                          MaterialLocalizations.of(context).copyButtonLabel,
                      copiedTooltip: context.l10n.timelineOutcomeCopied,
                      iconSize: 14,
                      padding: const EdgeInsets.all(4),
                      constraints: const BoxConstraints(
                        minWidth: 26,
                        minHeight: 26,
                      ),
                    ),
                    ?readAction,
                    if (widget.completedAt case final time?)
                      SelectionContainer.disabled(
                        child: Text(
                          _time(time),
                          style: context.text.labelSmall?.copyWith(
                            color: context.colors.onSurfaceVariant,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _readAction(
    BuildContext context,
    ConversationSpeechAccess speech,
    Object owner,
    SpeechPhase? phase,
    bool inputActive,
  ) {
    final l10n = context.l10n;
    return IconButton(
      key: ValueKey(('read-aloud', owner)),
      tooltip: phase == null ? l10n.speechReadAloud : l10n.speechStopReading,
      onPressed: inputActive
          ? null
          : () => _toggleReading(context, speech, owner),
      iconSize: 14,
      padding: const EdgeInsets.all(4),
      visualDensity: VisualDensity.standard,
      constraints: const BoxConstraints.tightFor(width: 26, height: 26),
      icon: phase == SpeechPhase.loading
          ? Semantics(
              label: l10n.speechLoading,
              liveRegion: true,
              child: const SizedBox.square(
                dimension: 12,
                child: CircularProgressIndicator(strokeWidth: 2),
              ),
            )
          : Icon(phase == null ? Icons.volume_up_outlined : Icons.stop_rounded),
    );
  }

  void _toggleReading(
    BuildContext context,
    ConversationSpeechAccess speech,
    Object owner,
  ) {
    if (!speech.isVisible()) return;
    final account = speech.account(readAloud: true);
    if (account == null) {
      openSpeechSettings(context, readAloud: true);
      return;
    }
    unawaited(
      speech.controller.toggleReadAloud(
        scope: speech,
        owner: owner,
        accountId: account,
        text: timelineMarkdownPlainText(widget.readAloudText!),
        onFailure: (failure) => speech.reportFailure(failure, readAloud: true),
        isEligible: () =>
            speech.isVisible() && speech.account(readAloud: true) == account,
      ),
    );
  }

  String _time(DateTime time) {
    final local = time.toLocal();
    final now = DateTime.now();
    final pattern = DateUtils.isSameDay(local, now)
        ? 'HH:mm'
        : local.year == now.year
        ? 'MM-dd HH:mm'
        : 'yyyy-MM-dd HH:mm';
    return DateFormat(pattern).format(local);
  }
}
