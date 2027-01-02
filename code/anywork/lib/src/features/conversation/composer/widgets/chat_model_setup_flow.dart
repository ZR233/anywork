import 'package:anywork_client/accounts.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../domain/models/chat_model_setup.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../shared/composer_configuration_bar.dart';
import '../../../../shared/model_route_selector.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/studio_menu_label.dart';
import '../../../../shared/widgets/studio_menu_button.dart';
import '../../../settings/accounts/account_setup.dart';
import '../../../status/session_selectors.dart';

ComposerConfigurationEntry guidedChatModelEntry({
  required ChatModelSetup setup,
  required bool enabled,
  required VoidCallback onActivate,
}) {
  final inline = _ChatModelSetupButton(
    setup: setup,
    onActivate: enabled ? onActivate : null,
  );
  return ComposerConfigurationEntry(
    id: 'native-model',
    inline: inline,
    measureInlineWidth: inline.measureInlineWidth,
    menuItem: _ChatModelSetupButton(
      setup: setup,
      onActivate: enabled ? onActivate : null,
      inMenu: true,
    ),
  );
}

Future<void> openChatModelSetup({
  required BuildContext context,
  required WidgetRef ref,
  required ChatModelSetup? Function() readMissingSetup,
  required ModelSelectionChanged onModelSelected,
}) async {
  final setup = readMissingSetup();
  if (setup == null) return;
  switch (setup.step) {
    case ChatModelSetupStep.loading:
      return;
    case ChatModelSetupStep.retry:
      await _retryObservation(ref, setup.accountId);
      return;
    case ChatModelSetupStep.chooseModel:
    case ChatModelSetupStep.reselectModel:
      break;
    case ChatModelSetupStep.addAccount:
    case ChatModelSetupStep.addModel:
    case ChatModelSetupStep.enableAccount:
    case ChatModelSetupStep.fixAccount:
    case ChatModelSetupStep.addKey:
      final saved = await openAccountSetup(
        context,
        accountId: setup.accountId,
        enableAccount: setup.step == ChatModelSetupStep.enableAccount,
        addModel: setup.step == ChatModelSetupStep.addModel,
      );
      if (!context.mounted || saved == null) return;
      final next = readMissingSetup();
      // Repaired existing routes can already send. Never select a model solely
      // because an editor returned an account ID.
      if (next == null ||
          (next.step != ChatModelSetupStep.loading &&
              next.step != ChatModelSetupStep.chooseModel &&
              next.step != ChatModelSetupStep.reselectModel)) {
        return;
      }
      break;
  }
  if (!context.mounted) return;
  final option = await showDialog<ModelSelectionOption>(
    context: context,
    builder: (_) => _ChatModelPicker(readMissingSetup: readMissingSetup),
  );
  if (!context.mounted || option == null || readMissingSetup() == null) return;
  final currentOptions = modelOptions(
    usableChatModelAccounts(
      ref.read(accountsStateProvider),
      ref.read(modelDirectoryStateProvider),
    ),
  );
  if (currentOptions.contains(option)) {
    await onModelSelected(option.accountId, option.modelId);
  }
}

String? chatModelSetupProblem(BuildContext context, ChatModelSetup setup) =>
    setup.problem ??
    (setup.unavailableModelId == null
        ? null
        : '${context.l10n.setupModelUnavailable}: ${setup.unavailableModelId}');

bool chatModelSetupHasAccountAction(ChatModelSetupStep step) => switch (step) {
  ChatModelSetupStep.loading ||
  ChatModelSetupStep.chooseModel ||
  ChatModelSetupStep.reselectModel => false,
  _ => true,
};

String chatModelSetupLabel(BuildContext context, ChatModelSetupStep step) {
  final l10n = context.l10n;
  return switch (step) {
    ChatModelSetupStep.loading => l10n.setupLoading,
    ChatModelSetupStep.retry => l10n.setupRetry,
    ChatModelSetupStep.addAccount => l10n.setupAddAccount,
    ChatModelSetupStep.chooseModel => l10n.setupChooseModel,
    ChatModelSetupStep.addModel => l10n.setupAddModel,
    ChatModelSetupStep.enableAccount => l10n.setupEnableAccount,
    ChatModelSetupStep.fixAccount => l10n.setupFixAccount,
    ChatModelSetupStep.addKey => l10n.setupAddKey,
    ChatModelSetupStep.reselectModel => l10n.setupReselectModel,
  };
}

Future<void> _retryObservation(WidgetRef ref, String? accountId) async {
  final demand = accountId == null
      ? ref.read(accountsRepositoryProvider).observeSummaries()
      : ref
            .read(modelsRepositoryProvider)
            .observeAccount(NativeAccountIdentity(accountId));
  await demand.release();
}

/// The compact route menu still owns ordinary route changes. This dialog
/// presents the same candidates when the user's action originated elsewhere
/// (Send/Enter or an account editor), independent of toolbar overflow.
class _ChatModelPicker extends ConsumerStatefulWidget {
  const _ChatModelPicker({required this.readMissingSetup});

  final ChatModelSetup? Function() readMissingSetup;

  @override
  ConsumerState<_ChatModelPicker> createState() => _ChatModelPickerState();
}

class _ChatModelPickerState extends ConsumerState<_ChatModelPicker> {
  String _query = '';

  @override
  Widget build(BuildContext context) {
    final accounts = ref.watch(accountsStateProvider);
    final directory = ref.watch(modelDirectoryStateProvider);
    final setup = widget.readMissingSetup();
    final selecting =
        setup?.step == ChatModelSetupStep.chooseModel ||
        setup?.step == ChatModelSetupStep.reselectModel;
    final loading = setup?.step == ChatModelSetupStep.loading;
    if (!selecting && !loading) {
      // The repaired route is ready, or the current facts require a different
      // action. Leave that action at the original composer model entry.
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && ModalRoute.isCurrentOf(context) == true) {
          Navigator.pop(context);
        }
      });
      return const SizedBox.shrink();
    }
    final options = modelOptions(usableChatModelAccounts(accounts, directory));
    return AlertDialog(
      title: Text(
        chatModelSetupLabel(
          context,
          setup?.step == ChatModelSetupStep.reselectModel
              ? ChatModelSetupStep.reselectModel
              : ChatModelSetupStep.chooseModel,
        ),
      ),
      content: loading
          ? Semantics(
              label: context.l10n.setupLoading,
              child: const LinearProgressIndicator(),
            )
          : SizedBox(
              width: 440,
              height: (MediaQuery.sizeOf(context).height * .48)
                  .clamp(80.0, 360.0)
                  .toDouble(),
              child: _choices(context, options),
            ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(MaterialLocalizations.of(context).cancelButtonLabel),
        ),
      ],
    );
  }

  Widget _choices(BuildContext context, List<ModelSelectionOption> options) {
    final rows = options
        .where(
          (option) =>
              option.displayName.toLowerCase().contains(_query) ||
              option.modelId.toLowerCase().contains(_query) ||
              option.accountName.toLowerCase().contains(_query),
        )
        .toList();
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        TextField(
          autofocus: true,
          key: const ValueKey('guided-chat-model-search'),
          decoration: InputDecoration(
            hintText: context.l10n.composerModelSearch,
            prefixIcon: const Icon(Icons.search_rounded),
          ),
          onChanged: (query) =>
              setState(() => _query = query.trim().toLowerCase()),
        ),
        Flexible(
          child: rows.isEmpty
              ? Padding(
                  padding: const EdgeInsets.all(12),
                  child: Text(context.l10n.composerModelSearchEmpty),
                )
              : ListView(
                  shrinkWrap: true,
                  children: [
                    for (final option in rows)
                      ListTile(
                        key: StudioDriverKeys.modelOption(
                          option.accountId,
                          option.modelId,
                        ),
                        title: Text(
                          '${option.displayName} · ${option.accountName}',
                        ),
                        onTap: () => Navigator.pop(context, option),
                      ),
                  ],
                ),
        ),
      ],
    );
  }
}

class _ChatModelSetupButton extends StatelessWidget {
  const _ChatModelSetupButton({
    required this.setup,
    required this.onActivate,
    this.inMenu = false,
  });

  final ChatModelSetup setup;
  final VoidCallback? onActivate;
  final bool inMenu;

  bool get _enabled =>
      onActivate != null && setup.step != ChatModelSetupStep.loading;

  double measureInlineWidth(BuildContext context) =>
      _label(context).measureWidth(context);

  @override
  Widget build(BuildContext context) {
    final label = chatModelSetupLabel(context, setup.step);
    final button = inMenu
        ? MenuItemButton(
            key: StudioDriverKeys.model,
            onPressed: _enabled ? onActivate : null,
            child: Text(label),
          )
        : TextButton(
            key: StudioDriverKeys.model,
            style: studioConfigurationButtonStyle(enabled: _enabled),
            onPressed: _enabled ? onActivate : null,
            child: _label(context),
          );
    final problem = chatModelSetupProblem(context, setup);
    return problem == null ? button : Tooltip(message: problem, child: button);
  }

  StudioMenuLabel _label(BuildContext context) => StudioMenuLabel(
    label: chatModelSetupLabel(context, setup.step),
    enabled: _enabled,
    maxWidth: 164,
  );
}
