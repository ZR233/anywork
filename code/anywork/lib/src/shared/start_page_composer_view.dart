import 'package:material_ui/material_ui.dart';

import 'composer_exceptions.dart';

/// Native 和 ACP 起始页共用的纯布局；调用方提供输入和准备流程的内容。
class StartPageComposerView extends StatelessWidget {
  const StartPageComposerView({
    required this.environmentBar,
    this.exceptions = const [],
    this.preparationControls,
    required this.composer,
    super.key,
  });

  final Widget environmentBar;
  final List<ComposerException> exceptions;
  final Widget? preparationControls;
  final Widget composer;

  @override
  Widget build(BuildContext context) => SafeArea(
    top: false,
    child: Align(
      alignment: Alignment.center,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 760),
        child: ComposerInputSection(
          exceptions: exceptions,
          composer: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              preparationControls ?? const SizedBox.shrink(),
              DecoratedBox(
                key: const ValueKey('start-creation-card'),
                decoration: BoxDecoration(
                  color: Theme.of(context).colorScheme.surfaceContainerLow,
                  borderRadius: BorderRadius.circular(16),
                  border: Border.all(
                    color: Theme.of(context).colorScheme.outlineVariant,
                  ),
                ),
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(4, 0, 4, 4),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [environmentBar, composer],
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    ),
  );
}
