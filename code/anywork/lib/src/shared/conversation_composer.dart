import 'dart:async';

import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../features/conversation/composer/widgets/composer_attachments.dart';
import '../features/conversation/composer/widgets/composer_paste_action.dart';
import '../features/conversation/composer/widgets/multiline_enter_shortcuts.dart';
import '../l10n/studio_l10n.dart';
import '../platform/desktop_drop_adapter.dart';
import '../platform/dropped_file.dart';
import 'composer_action_button.dart';
import 'composer_input_frame.dart';
import 'composer_notice.dart';
import 'studio_driver_keys.dart';
import 'skill_completion.dart';
import 'session_reference_widgets.dart';
import 'speech/conversation_speech_scope.dart';
import 'speech/speech_controller.dart';
import 'speech/speech_input_control.dart';

/// The shared drop surface awaits the handler before releasing borrowed files.
typedef ComposerDropHandler = Future<void> Function(
  List<DroppedFileTransfer> files,
  bool Function() isCurrent,
);

/// An owner-qualified action; editor composition is checked before send actions.
final class ComposerActionPresentation {
  const ComposerActionPresentation({
    required this.state,
    required this.tooltip,
    this.onPressed,
    this.buttonKey,
    this.progressKey,
  });

  final ComposerActionButtonState state;
  final String tooltip;
  final VoidCallback? onPressed;
  final Key? buttonKey;
  final Key? progressKey;
}

/// The shared editor, attachments and toolbar for every conversation backend.
///
/// Only local editing state lives here. Drafts and protocol commands remain with
/// the owner supplying [text], [onTextChanged] and qualified actions.
class ConversationComposer extends StatelessWidget {
  const ConversationComposer({
    required this.identity,
    required this.text,
    required this.inputKey,
    required this.onTextChanged,
    required this.primaryAction,
    this.onSubmit,
    this.enabled = true,
    this.autofocus = false,
    this.creationCard = false,
    this.compact = false,
    this.dragging = false,
    this.configuration,
    this.attachments = const [],
    this.onRemoveAttachment,
    this.canAttach = false,
    this.onPickLocal,
    this.onAddUrl,
    this.onDropFiles,
    this.onPaste,
    this.onKeyEvent,
    this.skillCompletionScope,
    this.skills = const [],
    this.skillCatalogBuilder,
    this.sessionReferences = const [],
    this.referenceProjectNames = const {},
    this.sessionCatalogBuilder,
    this.receiverThreadId,
    this.onSessionReferencesChanged,
    super.key,
  });

  final Object identity;

  /// Null for ACP. A changed workspace retires only completion, not the draft.
  final Object? skillCompletionScope;
  final List<SkillSummaryView> skills;
  final SkillCatalogBuilder? skillCatalogBuilder;
  final List<SessionReference> sessionReferences;
  final Map<String, String> referenceProjectNames;
  final SessionReferenceCatalogBuilder? sessionCatalogBuilder;
  final String? receiverThreadId;
  final ValueChanged<List<SessionReference>>? onSessionReferencesChanged;

  bool acceptSessionReference(SessionReference reference) =>
      enabled &&
      onSessionReferencesChanged != null &&
      reference.threadId != receiverThreadId &&
      (sessionReferences.length < 16 ||
          sessionReferences.any((item) => item.threadId == reference.threadId));

  void addSessionReference(SessionReference reference) {
    if (!acceptSessionReference(reference) ||
        sessionReferences.any((item) => item.threadId == reference.threadId)) {
      return;
    }
    onSessionReferencesChanged!([...sessionReferences, reference]);
  }

  void removeSessionReference(SessionReference reference) {
    if (!enabled) return;
    onSessionReferencesChanged?.call([
      for (final item in sessionReferences)
        if (item.threadId != reference.threadId) item,
    ]);
  }

  final String text;
  final Key inputKey;
  final ValueChanged<String> onTextChanged;
  final ComposerActionPresentation primaryAction;
  final VoidCallback? onSubmit;
  final bool enabled;
  final bool autofocus;
  final bool creationCard;
  final bool compact;
  final bool dragging;
  final Widget? configuration;
  final List<AttachmentRef> attachments;
  final Future<void> Function(String)? onRemoveAttachment;
  final bool canAttach;
  final Future<void> Function(bool Function() isCurrent)? onPickLocal;
  final Future<void> Function(String url, bool Function() isCurrent)? onAddUrl;
  final ComposerDropHandler? onDropFiles;
  final void Function(
    Future<void> Function() pasteText,
    bool Function() isCurrent,
  )?
  onPaste;
  final KeyEventResult Function(FocusNode node, KeyEvent event)? onKeyEvent;

  @override
  Widget build(BuildContext context) =>
      _ConversationComposerScope(key: ValueKey(identity), composer: this);
}

class _ConversationComposerScope extends StatefulWidget {
  const _ConversationComposerScope({required this.composer, super.key});

  final ConversationComposer composer;

  @override
  State<_ConversationComposerScope> createState() =>
      _ConversationComposerState();
}

class _ConversationComposerState extends State<_ConversationComposerScope>
    with ComposerNotice<_ConversationComposerScope> {
  ConversationComposer get _composer => widget.composer;

  late final _controller = TextEditingController.fromValue(
    TextEditingValue(
      text: _composer.text,
      selection: TextSelection.collapsed(offset: _composer.text.length),
    ),
  );
  late final FocusNode _focusNode = FocusNode(onKeyEvent: _handleEditorKeyEvent)
    ..addListener(_handleFocusChanged);
  var _focusGeneration = 0;
  var _dragging = false;
  var _referenceDropRevision = 0;
  final _attachmentErrors = <String, String>{};
  final _removing = <String>{};
  final _speechOwner = Object();
  final _speechFocus = FocusNode(canRequestFocus: false, skipTraversal: true);
  ConversationSpeechAccess? _speech;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final speech = ConversationSpeechScope.maybeOf(context);
    if (_speech != speech) _cancelSpeech();
    _speech = speech;
  }

  void _handleFocusChanged() {
    if (!_focusNode.hasFocus) _focusGeneration++;
  }

  KeyEventResult _handleEditorKeyEvent(FocusNode node, KeyEvent event) {
    final handler = _composer.onKeyEvent;
    if (handler == null || _controller.value.composing.isValid) {
      return KeyEventResult.ignored;
    }
    return handler(node, event);
  }

  @override
  void didUpdateWidget(covariant _ConversationComposerScope oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!_composer.enabled) _cancelSpeech();
    _attachmentErrors.removeWhere(
      (id, _) => !_composer.attachments.any((item) => item.id == id),
    );
    if (_composer.text == _controller.text) return;
    final previousLength = _controller.text.length;
    final selection = _controller.selection;
    final wasAtEnd =
        selection.isCollapsed && selection.baseOffset == previousLength;
    final nextSelection = wasAtEnd
        ? TextSelection.collapsed(offset: _composer.text.length)
        : selection.isValid
        ? selection.copyWith(
            baseOffset: selection.baseOffset.clamp(0, _composer.text.length),
            extentOffset: selection.extentOffset.clamp(
              0,
              _composer.text.length,
            ),
          )
        : TextSelection.collapsed(offset: _composer.text.length);
    _controller.value = TextEditingValue(
      text: _composer.text,
      selection: nextSelection,
    );
  }

  @override
  void dispose() {
    _cancelSpeech();
    // Descendant editors are unmounted before their controller owner. Invalidate
    // the retired selection so a framework paste already awaiting the clipboard
    // cannot resume against this draft, even when it does not check mounted.
    _controller.value = const TextEditingValue();
    _controller.dispose();
    _focusNode.dispose();
    _speechFocus.dispose();
    super.dispose();
  }

  bool Function() _captureEligibility() {
    return () => mounted && _composer.enabled;
  }

  bool Function() _capturePasteEligibility() {
    // Returning focus must not reactivate a paste started before leaving.
    final generation = _focusGeneration;
    return () =>
        mounted &&
        _composer.enabled &&
        _focusNode.hasFocus &&
        _focusGeneration == generation;
  }

  Future<void> _removeAttachment(String id) async {
    final remove = _composer.onRemoveAttachment;
    if (remove == null || !_removing.add(id)) return;
    try {
      await remove(id);
      if (mounted && _attachmentErrors.containsKey(id)) {
        setState(() => _attachmentErrors.remove(id));
      }
    } catch (error) {
      if (!mounted) return;
      final message = context.recoveryIssueFailureLabel(error);
      if (_composer.attachments.any((attachment) => attachment.id == id)) {
        setState(() => _attachmentErrors[id] = message);
      } else {
        showComposerNotice(message);
      }
    } finally {
      _removing.remove(id);
    }
  }

  Future<void> _addUrl() async {
    final isCurrent = _captureEligibility();
    final onAddUrl = _composer.onAddUrl;
    var draft = '';
    final url = await showDialog<String>(
      context: context,
      builder: (context) => AlertDialog(
        key: StudioDriverKeys.attachmentUrlDialog,
        title: Text(context.l10n.composerAddUrlTitle),
        content: TextField(
          key: StudioDriverKeys.attachmentUrlInput,
          autofocus: true,
          onChanged: (value) => draft = value,
          onSubmitted: (value) => Navigator.pop(context, value.trim()),
          decoration: const InputDecoration(hintText: 'https://…'),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: Text(context.l10n.commonCancel),
          ),
          FilledButton(
            key: StudioDriverKeys.attachmentUrlSubmit,
            onPressed: () => Navigator.pop(context, draft.trim()),
            child: Text(context.l10n.composerAddUrlConfirm),
          ),
        ],
      ),
    );
    if (isCurrent() && url != null && url.isNotEmpty) {
      await onAddUrl?.call(url, isCurrent);
    }
  }

  @override
  Widget build(BuildContext context) {
    final speech = _speech;
    if (speech == null) return _buildComposer(context);
    return Consumer(
      builder: (context, ref, _) {
        final activity = ref.watch(
          speechControllerProvider.select(
            (activity) =>
                activity?.scope == speech && activity?.owner == _speechOwner
                ? activity
                : null,
          ),
        );
        return _buildComposer(
          context,
          speechControl: _composer.enabled
              ? SpeechInputControl(
                  access: speech,
                  owner: _speechOwner,
                  activity: activity,
                  onText: _insertSpokenText,
                )
              : null,
          speechActive: activity != null,
        );
      },
    );
  }

  Widget _buildComposer(
    BuildContext context, {
    SpeechInputControl? speechControl,
    bool speechActive = false,
  }) {
    final action = _composer.primaryAction;
    Widget buildEditor() => MultilineEnterShortcuts(
      controller: _controller,
      child: TextField(
        key: _composer.inputKey,
        controller: _controller,
        focusNode: _focusNode,
        autofocus: _composer.autofocus,
        enabled: _composer.enabled,
        minLines: _composer.compact ? 2 : 3,
        maxLines: 8,
        textInputAction: TextInputAction.send,
        onChanged: _composer.onTextChanged,
        onSubmitted: (_) => _submit(),
        decoration: InputDecoration(
          hintText: context.l10n.composerHint,
          isDense: true,
          filled: false,
          contentPadding: const EdgeInsets.symmetric(vertical: 8),
          border: InputBorder.none,
          enabledBorder: InputBorder.none,
          focusedBorder: InputBorder.none,
          disabledBorder: InputBorder.none,
        ),
      ),
    );
    Widget editor = SkillCompletion(
      scope: _composer.skillCompletionScope,
      controller: _controller,
      focusNode: _focusNode,
      skills: _composer.skills,
      enabled: _composer.enabled,
      onChanged: _composer.onTextChanged,
      catalogBuilder: _composer.skillCatalogBuilder,
      sessionCatalogBuilder: _composer.sessionCatalogBuilder,
      onSessionSelected: _composer.onSessionReferencesChanged == null
          ? null
          : _composer.addSessionReference,
      acceptSessionReference: _composer.acceptSessionReference,
      child: buildEditor(),
    );
    if (_composer.onPaste case final onPaste?) {
      editor = Actions(
        actions: {
          PasteTextIntent: ComposerPasteAction(
            canPaste: () => _composer.enabled && _focusNode.hasFocus,
            paste: (pasteText) =>
                onPaste(pasteText, _capturePasteEligibility()),
          ),
        },
        child: editor,
      );
    }
    Widget buildFrame({bool referenceDragging = false}) => ComposerInputFrame(
      creationCard: _composer.creationCard,
      compact: _composer.compact,
      dragging: _dragging || _composer.dragging,
      referenceDragging: referenceDragging,
      referenceDropRevision: _referenceDropRevision,
      configuration: speechControl == null
          ? _composer.configuration
          : _configurationWithSpeech(speechControl),
      attachmentAction: AttachmentMenu(
        enabled: _composer.canAttach,
        onPickLocal: () async {
          await _composer.onPickLocal?.call(_captureEligibility());
        },
        onAddUrl: _addUrl,
      ),
      primaryAction: ComposerActionButton(
        state: action.state,
        tooltip: action.tooltip,
        buttonKey: action.buttonKey,
        progressKey: action.progressKey,
        onPressed:
            action.onPressed == null ||
                (speechActive && _isSendAction(action.state))
            ? null
            : _primaryAction,
      ),
      editor: editor,
      attachments: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SessionReferenceRail(
            references: _composer.sessionReferences,
            projectNames: _composer.referenceProjectNames,
            animateAdditions: true,
            onRemove:
                _composer.enabled &&
                    _composer.onSessionReferencesChanged != null
                ? _composer.removeSessionReference
                : null,
          ),
          if (_composer.sessionReferences.length >= 16)
            Text(
              context.l10n.sessionReferenceLimit,
              style: Theme.of(context).textTheme.labelSmall,
            ),
          if (_composer.attachments.isNotEmpty)
            AttachmentReferenceRail(
              attachments: _composer.attachments,
              errors: _attachmentErrors,
              enabled: _composer.onRemoveAttachment != null,
              onRemove: (id) => unawaited(_removeAttachment(id)),
            ),
        ],
      ),
    );
    final frame = _composer.onSessionReferencesChanged == null
        ? buildFrame()
        : DragTarget<SessionReference>(
            key: const ValueKey('session-reference-drop-target'),
            onWillAcceptWithDetails: (details) =>
                _composer.enabled &&
                (_composer.acceptSessionReference(details.data)),
            onAcceptWithDetails: (details) {
              if (!_composer.enabled ||
                  !(_composer.acceptSessionReference(details.data))) {
                return;
              }
              _composer.addSessionReference(details.data);
              setState(() => _referenceDropRevision++);
              _focusNode.requestFocus();
            },
            builder: (context, candidates, rejected) =>
                buildFrame(referenceDragging: candidates.isNotEmpty),
          );
    final onDrop = _composer.onDropFiles;
    if (onDrop == null) return frame;
    return DesktopFileDropTarget(
      enabled: _composer.canAttach,
      onEnter: () => setState(() => _dragging = true),
      onLeave: () {
        if (_dragging) setState(() => _dragging = false);
      },
      onDrop: (files) {
        if (_dragging) setState(() => _dragging = false);
        return onDrop(files, _captureEligibility());
      },
      child: frame,
    );
  }

  void _insertSpokenText(String spoken) {
    if (!mounted || !_composer.enabled || _speech?.isVisible() != true) return;
    final value = _controller.value;
    final selection = value.selection;
    final range = selection.isValid && selection.end <= value.text.length
        ? selection
        : TextSelection.collapsed(offset: value.text.length);
    final text = value.text.replaceRange(range.start, range.end, spoken);
    _controller.value = TextEditingValue(
      text: text,
      selection: TextSelection.collapsed(offset: range.start + spoken.length),
    );
    _composer.onTextChanged(text);
    if (_speechFocus.hasFocus) _focusNode.requestFocus();
  }

  void _submit() {
    final state = _composer.primaryAction.state;
    if (!_composer.enabled ||
        !_isSendAction(state) ||
        _speechBlocksSend ||
        _controller.value.composing.isValid) {
      return;
    }
    _composer.onSubmit?.call();
  }

  Widget _configurationWithSpeech(SpeechInputControl control) {
    final configuration = _composer.configuration;
    final speech = Focus(focusNode: _speechFocus, child: control);
    if (configuration == null) {
      return Align(alignment: AlignmentDirectional.centerEnd, child: speech);
    }
    return LayoutBuilder(
      builder: (context, constraints) {
        // Leave room for the existing configuration overflow button. On the
        // narrowest windows, stack rather than hide any active voice controls.
        if (constraints.maxWidth < SpeechInputControl.recordingWidth + 36) {
          return Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.end,
            children: [configuration, speech],
          );
        }
        return Row(
          children: [
            Expanded(child: configuration),
            speech,
          ],
        );
      },
    );
  }

  void _primaryAction() {
    final action = _composer.primaryAction;
    if (_isSendAction(action.state) &&
        (!_composer.enabled ||
            _speechBlocksSend ||
            _controller.value.composing.isValid)) {
      return;
    }
    action.onPressed?.call();
  }

  bool _isSendAction(ComposerActionButtonState state) =>
      state == ComposerActionButtonState.send ||
      state == ComposerActionButtonState.sendAndContinue;

  bool get _speechBlocksSend {
    final speech = _speech;
    return speech != null &&
        speech.controller.blocksInput(speech, _speechOwner);
  }

  void _cancelSpeech() {
    final speech = _speech;
    if (speech != null) speech.controller.cancelInput(speech, _speechOwner);
  }
}
