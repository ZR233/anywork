import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/routing/app_route.dart';
import '../../../../domain/models/chat_model_setup.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../shared/composer_configuration_bar.dart';
import '../../../status/session_selectors.dart' show modelOptions;
import '../view_models/start_backend_view_model.dart';
import '../views/start_model_selector_view.dart';
import 'chat_model_setup_flow.dart';

ComposerConfigurationEntry startModelConfigurationEntry({
  required Object id,
  required BuildContext context,
  required WidgetRef ref,
  required String? workspaceId,
  ChatModelSetup? modelSetup,
  VoidCallback? onModelSetup,
}) {
  final provider = startBackendViewModelProvider(workspaceId);
  final state = ref.watch(provider);
  final actions = ref.read(provider.notifier);
  final accounts = modelSetup == null
      ? state.modelAccounts
      : usableChatModelAccounts(
          ref.watch(accountsStateProvider),
          ref.watch(modelDirectoryStateProvider),
        );
  if (modelSetup != null &&
      onModelSetup != null &&
      modelOptions(accounts).isEmpty &&
      state.services.isEmpty &&
      state.diagnostics.isEmpty) {
    return guidedChatModelEntry(
      setup: modelSetup,
      enabled: state.enabled && state.nativeEnabled,
      onActivate: onModelSetup,
    );
  }
  StartModelSelectorView selector(bool inMenu) => StartModelSelectorView(
    inMenu: inMenu,
    state: state,
    onSelectModel: actions.selectModel,
    onSelectService: actions.select,
    onManageServices: () => const SettingsRoute().go(context),
    modelSetup: modelSetup,
    onModelSetup: onModelSetup,
    guidedAccounts: modelSetup == null ? null : accounts,
  );
  final inline = selector(false);
  return ComposerConfigurationEntry(
    id: id,
    inline: inline,
    measureInlineWidth: inline.measureInlineWidth,
    menuItem: selector(true),
  );
}
