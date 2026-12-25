import 'package:material_ui/material_ui.dart';

import '../l10n/studio_l10n.dart';
import 'studio_copy_button.dart';

final class ComposerExceptionAction {
  const ComposerExceptionAction(this.label, this.invoke, {required this.id});

  final String label;
  final VoidCallback invoke;

  /// Identity of both the operation and its target, not its localized label.
  final Object id;
}

final class ComposerException {
  const ComposerException({
    required this.summary,
    this.detail,
    this.actions = const [],
    this.summaryKey,
  });

  final String summary;
  final String? detail;
  final List<ComposerExceptionAction> actions;
  final Key? summaryKey;

  String get copyText {
    final text = detail;
    if (text == null) return summary;
    return text.contains(summary) ? text : '$summary\n$text';
  }
}

/// Places exceptions immediately above the input without changing the
/// editor's slot when the list changes.
class ComposerInputSection extends StatelessWidget {
  const ComposerInputSection({
    required this.composer,
    this.exceptions = const [],
    super.key,
  });

  final Widget composer;
  final List<ComposerException> exceptions;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      ComposerExceptionStrip(exceptions: exceptions),
      composer,
    ],
  );
}

/// Only the first reason is shown inline. Details and their actions use their
/// own scrollable surface so they cannot squeeze the editor or live output.
class ComposerExceptionStrip extends StatefulWidget {
  const ComposerExceptionStrip({required this.exceptions, super.key});

  static const detailsKey = ValueKey('composer-exception-details');

  final List<ComposerException> exceptions;

  /// Read-only diagnostics from another surface (e.g. a specific attachment).
  static Future<void> showDetails(
    BuildContext context,
    List<ComposerException> exceptions,
  ) async {
    await _detailsDialog(context, exceptions);
  }

  @override
  State<ComposerExceptionStrip> createState() => _ComposerExceptionStripState();
}

class _ComposerExceptionStripState extends State<ComposerExceptionStrip> {
  Set<Object>? _offeredActions;

  Iterable<ComposerExceptionAction> get _actions =>
      widget.exceptions.expand((item) => item.actions);

  @override
  void didUpdateWidget(covariant ComposerExceptionStrip oldWidget) {
    super.didUpdateWidget(oldWidget);
    // If a target or its eligibility disappears while the modal is open,
    // the old offer stays retired even if it subsequently comes back.
    _offeredActions?.retainAll(_actions.map((action) => action.id));
  }

  Future<void> _openDetails() async {
    if (_offeredActions != null) return;
    _offeredActions = _actions.map((action) => action.id).toSet();
    final selected = await _detailsDialog(
      context,
      widget.exceptions,
      includeActions: true,
    );
    final offered = _offeredActions;
    _offeredActions = null;
    if (!mounted || selected == null || offered?.contains(selected) != true) {
      return;
    }
    // Run only the current callback, not a closure captured by the dialog.
    for (final action in _actions) {
      if (action.id == selected) {
        action.invoke();
        break;
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final exceptions = widget.exceptions;
    if (exceptions.isEmpty) return const SizedBox.shrink();
    final first = exceptions.first;
    final hasDetails =
        first.detail != null ||
        first.actions.isNotEmpty ||
        exceptions.length > 1;
    final reason = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
      child: Row(
        children: [
          Icon(
            Icons.warning_amber_rounded,
            size: 18,
            color: Theme.of(context).colorScheme.error,
          ),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              first.summary,
              key: first.summaryKey,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
        ],
      ),
    );
    return Semantics(
      container: true,
      liveRegion: true,
      label: first.summary,
      button: hasDetails ? true : null,
      onTap: hasDetails ? _openDetails : null,
      hint: hasDetails ? context.l10n.settingsOpenDetails : null,
      child: hasDetails
          ? Material(
              type: MaterialType.transparency,
              child: InkWell(
                key: ComposerExceptionStrip.detailsKey,
                onTap: _openDetails,
                excludeFromSemantics: true,
                child: ExcludeSemantics(child: reason),
              ),
            )
          : ExcludeSemantics(child: reason),
    );
  }
}

Future<Object?> _detailsDialog(
  BuildContext context,
  List<ComposerException> exceptions, {
  bool includeActions = false,
}) => showDialog<Object>(
  context: context,
  useRootNavigator: false,
  builder: (context) => AlertDialog(
    title: Text(context.l10n.settingsOpenDetails),
    scrollable: true,
    content: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final (index, item) in exceptions.indexed) ...[
          if (index > 0) const Divider(),
          SelectableText(
            item.copyText,
            key: index > 0 ? item.summaryKey : null,
          ),
          if (includeActions && item.actions.isNotEmpty)
            Wrap(
              children: [
                for (final action in item.actions)
                  TextButton(
                    onPressed: () => Navigator.pop(context, action.id),
                    child: Text(action.label),
                  ),
              ],
            ),
        ],
      ],
    ),
    actions: [
      StudioCopyIconButton(
        buttonKey: const ValueKey('composer-exception-copy'),
        text: exceptions.map((item) => item.copyText).join('\n\n'),
      ),
      TextButton(
        onPressed: () => Navigator.pop(context),
        child: Text(MaterialLocalizations.of(context).closeButtonLabel),
      ),
    ],
  ),
);
