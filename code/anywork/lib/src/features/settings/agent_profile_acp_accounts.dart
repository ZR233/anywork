import 'package:anywork_client/accounts.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/account_domains.dart';
import '../../presentation/providers/use_client_resource.dart';

final agentProfileAcpAccountsProvider = Provider.autoDispose<AccountsState>((
  ref,
) {
  useClientResource(
    ref,
    () => ref.read(accountsRepositoryProvider).observeSummaries(),
    owner: 'agent-profile-acp-accounts',
  );
  return ref.watch(accountsStateProvider);
});

String agentProfileAcpAccountLabel(
  BuildContext context,
  AccountsState? state,
  String id,
) {
  final l10n = context.l10n;
  final account = state?.account(AcpAccountIdentity(id));
  if (account?.acpEnabled == false) {
    return l10n.settingsAgentProfileAcpAccountDisabled(account!.name, id);
  }
  if (account != null) return account.name;
  return state?.loaded == true
      ? l10n.settingsAgentRouteUnavailable(id)
      : l10n.settingsAgentProfileAcpAccountUnverified(id);
}
