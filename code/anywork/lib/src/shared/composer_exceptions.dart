import 'package:material_ui/material_ui.dart';

import '../l10n/studio_l10n.dart';
import 'studio_copy_button.dart';

final class ComposerExceptionAction {
  const ComposerExceptionAction(this.label, this.invoke);

  final String label;
  final VoidCallback invoke;
}

final class ComposerException {
  const ComposerException({
    required this.summary,
    this.detail,
    this.primary,
    this.secondary = const [],
    this.summaryKey,
  });

  final String summary;
  final String? detail;
  final ComposerExceptionAction? primary;
  final List<ComposerExceptionAction> secondary;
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
    this.primaryControl,
    super.key,
  });

  final Widget composer;
  final List<ComposerException> exceptions;
  final Widget? primaryControl;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      ComposerExceptionStrip(
        exceptions: exceptions,
        primaryControl: primaryControl,
      ),
      composer,
    ],
  );
}

/// The caller supplies exceptions in priority order. Only the first reason and
/// its real recovery action are shown inline; the detail dialog uses its own
/// height so long diagnostics cannot squeeze the editor or live output.
class ComposerExceptionStrip extends StatelessWidget {
  const ComposerExceptionStrip({
    required this.exceptions,
    this.primaryControl,
    this.showReason = true,
    super.key,
  });

  final List<ComposerException> exceptions;

  /// For real controls with their own popover (e.g. a model selector).
  final Widget? primaryControl;
  final bool showReason;

  static Future<void> showDetails(
    BuildContext context,
    List<ComposerException> exceptions,
  ) async {
    final action = await showDialog<ComposerExceptionAction>(
      context: context,
      // Keep the dialog in the same surface, with its locale and viewport.
      useRootNavigator: false,
      builder: (context) => AlertDialog(
        title: Text(context.l10n.settingsOpenDetails),
        scrollable: true,
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (final (index, item) in exceptions.indexed) ...[
              if (index != 0) const Divider(),
              if (index > 0 &&
                  item.detail != null &&
                  !item.detail!.contains(item.summary))
                Text(item.summary, key: item.summaryKey),
              SelectableText(
                item.detail ?? item.summary,
                key:
                    index > 0 &&
                        (item.detail == null ||
                            item.detail!.contains(item.summary))
                    ? item.summaryKey
                    : null,
              ),
              Wrap(
                children: [
                  if (item.primary case final primary? when index != 0)
                    _dialogAction(context, primary),
                  for (final secondary in item.secondary)
                    _dialogAction(context, secondary),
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
    if (context.mounted) action?.invoke();
  }

  static Widget _dialogAction(
    BuildContext context,
    ComposerExceptionAction action,
  ) => TextButton(
    onPressed: () => Navigator.pop(context, action),
    child: Text(action.label),
  );

  @override
  Widget build(BuildContext context) {
    if (exceptions.isEmpty) return const SizedBox.shrink();
    final first = exceptions.first;
    final reason = Row(
      children: [
        Icon(
          Icons.warning_amber_rounded,
          size: 18,
          color: Theme.of(context).colorScheme.error,
        ),
        const SizedBox(width: 6),
        Expanded(
          child: Semantics(
            liveRegion: true,
            child: Text(
              first.summary,
              key: first.summaryKey,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ),
        ),
      ],
    );
    final controls = <Widget>[
      if (primaryControl case final control?)
        control
      else if (first.primary case final primary?)
        TextButton(onPressed: primary.invoke, child: Text(primary.label)),
      if (first.detail != null ||
          first.secondary.isNotEmpty ||
          exceptions.length > 1)
        IconButton(
          key: const ValueKey('composer-exception-details'),
          tooltip: context.l10n.settingsOpenDetails,
          onPressed: () => showDetails(context, exceptions),
          icon: const Icon(Icons.more_horiz, size: 20),
        ),
    ];
    return Material(
      type: MaterialType.transparency,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8),
        child: LayoutBuilder(
          builder: (context, constraints) {
            if (!showReason && controls.isEmpty) return const SizedBox.shrink();
            if (controls.isEmpty) {
              return Padding(
                padding: const EdgeInsets.symmetric(vertical: 6),
                child: reason,
              );
            }
            final actions = Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              alignment: WrapAlignment.end,
              children: controls,
            );
            if (!showReason) return actions;
            final scale = MediaQuery.textScalerOf(context).scale(14) / 14;
            if (constraints.maxWidth < 380 * scale) {
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Padding(
                    padding: const EdgeInsets.only(top: 6),
                    child: reason,
                  ),
                  actions,
                ],
              );
            }
            return Row(
              children: [
                Expanded(child: reason),
                const SizedBox(width: 8),
                ConstrainedBox(
                  constraints: BoxConstraints(
                    maxWidth: constraints.maxWidth * 0.52,
                  ),
                  child: actions,
                ),
              ],
            );
          },
        ),
      ),
    );
  }
}
