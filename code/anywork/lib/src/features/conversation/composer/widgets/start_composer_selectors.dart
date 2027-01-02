import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../domain/models/chat_model_setup.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/composer_configuration_bar.dart';
import '../../../status/session_selectors.dart';
import '../state/composer_view_state.dart';
import '../view_models/composer_view_model.dart';
import 'start_model_selector.dart';
import '../views/composer_route_selectors.dart';

class StartComposerSelectors extends ConsumerWidget {
  const StartComposerSelectors({
    required this.workspaceId,
    this.modelSetup,
    this.onModelSetup,
    super.key,
  });

  final String workspaceId;
  final ChatModelSetup? modelSetup;
  final VoidCallback? onModelSetup;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final provider = composerViewModelProvider(
      ComposerTarget.start(workspaceId: workspaceId),
    );
    final state = ref.watch(provider).value;
    final start = state?.start;
    if (start == null) return const SizedBox.shrink();
    final actions = ref.read(provider.notifier);
    final mode = start.mode;
    final route = start.displayRoute(mode);
    final enabled = start.settingsLoaded && !start.submitting;
    SessionModeSelector modeSelector(bool inMenu) => SessionModeSelector(
      inMenu: inMenu,
      catalog: state!.modeCatalog,
      mode: mode,
      enabled: enabled && start.project != null,
      lockedHint: start.project == null
          ? context.l10n.statusModeNeedsProject
          : context.l10n.statusSelectorsNotReady,
      onSelected: actions.setMode,
    );
    ReasoningEffortSelector effortSelector(bool inMenu) =>
        ReasoningEffortSelector(
          inMenu: inMenu,
          accounts: start.accounts,
          accountId: route?.accountId ?? '',
          modelId: route?.modelId ?? '',
          effort: route?.effort,
          enabled: enabled,
          pending: start.routePending(mode),
          onEffortSelected: actions.setEffort,
        );
    final inlineMode = modeSelector(false);
    final inlineEffort = effortSelector(false);
    return ComposerConfigurationBar(
      key: StudioDriverKeys.startPageSelectors,
      moreTooltip: context.l10n.acpConfigMoreLabel,
      entries: [
        ComposerConfigurationEntry(
          id: 'native-mode',
          inline: inlineMode,
          measureInlineWidth: inlineMode.measureInlineWidth,
          menuItem: modeSelector(true),
        ),
        startModelConfigurationEntry(
          id: 'native-model',
          context: context,
          ref: ref,
          workspaceId: workspaceId,
          modelSetup: modelSetup,
          onModelSetup: onModelSetup,
        ),
        if (modelSetup == null) ...[
          ComposerConfigurationEntry(
            id: 'native-effort',
            inline: inlineEffort,
            measureInlineWidth: inlineEffort.measureInlineWidth,
            menuItem: effortSelector(true),
          ),
          ?serviceTierConfigurationEntry(
            accounts: start.accounts,
            accountId: route?.accountId ?? '',
            modelId: route?.modelId ?? '',
            serviceTier: start.sessionDraft.serviceTierIntents[mode.id],
            enabled: enabled,
            onSelected: actions.setServiceTier,
          ),
        ],
      ],
    );
  }
}
