import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/model_directory.dart';

import '../../../../domain/models/chat_model_setup.dart';
import 'composer_view_state.dart';

ChatModelSetup? composerModelSetup(
  ComposerViewState view,
  AccountsState accounts,
  ModelDirectoryState directory,
) {
  if (view.start case final start?) {
    if (start.sessionDraft.forProject(start.project?.id).acpAccountId != null) {
      return null;
    }
    final route = start.displayRoute(start.mode);
    return resolveChatModelSetup(
      settingsLoaded: start.settingsLoaded,
      accounts: accounts,
      directory: directory,
      accountId: route?.accountId,
      modelId: route?.modelId,
    );
  }
  final thread = view.thread;
  if (thread == null || !thread.modelUnavailable || thread.routePending) {
    return null;
  }
  final route = thread.displayRoute;
  return resolveChatModelSetup(
    settingsLoaded: thread.settingsLoaded,
    accounts: accounts,
    directory: directory,
    accountId: route?.accountId,
    modelId: route?.modelId,
    routeRejected: true,
  );
}
