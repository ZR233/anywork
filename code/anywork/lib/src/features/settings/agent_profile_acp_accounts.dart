import 'package:anywork_client/accounts.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/studio_l10n.dart';

String agentProfileAcpAccountLabel(
  BuildContext context,
  AccountsState? state,
  String id,
) {
  final l10n = context.l10n;
  final account = state?.account(AcpAccountIdentity(id));
  if (account?.acpEnabled == false) {
    return l10n.settingsAgentProfileAcpAccountDisabled(account!.name);
  }
  if (account != null) return account.name;
  return state?.loaded == true
      ? l10n.accountUnavailable
      : l10n.settingsAgentProfileAcpAccountUnverified;
}
