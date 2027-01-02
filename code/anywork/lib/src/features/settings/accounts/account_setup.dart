import 'package:anywork_client/accounts.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../app/routing/app_route.dart';
import '../../../l10n/app_localizations.dart';
import '../../../presentation/providers/account_domains.dart';
import 'connectors/account_strings.dart';
import 'state/account_presentations.dart';
import 'view_models/accounts_view_model.dart';

/// Covers the caller with the existing account editor instead of navigating
/// its workspace or replacing its settings section.
Future<String?> openAccountSetup(
  BuildContext context, {
  String? accountId,
  bool deepSeek = false,
  bool addModel = false,
  bool enableAccount = false,
}) {
  if (enableAccount) {
    if (accountId == null || accountId.isEmpty) {
      return Future.error(
        ArgumentError('Enabling an account requires its id.'),
      );
    }
    return showDialog<String>(
      context: context,
      barrierDismissible: false,
      builder: (_) => _EnableAccountDialog(accountId: accountId),
    );
  }
  return accountId == null
      ? AccountCreateRoute(
          $extra: true,
          deepSeek: deepSeek,
        ).push<String>(context)
      : AccountEditRoute(
          kind: AccountKind.native,
          accountId: accountId,
          addModel: addModel,
          $extra: true,
        ).push<String>(context);
}

class _EnableAccountDialog extends ConsumerStatefulWidget {
  const _EnableAccountDialog({required this.accountId});

  final String accountId;

  @override
  ConsumerState<_EnableAccountDialog> createState() =>
      _EnableAccountDialogState();
}

class _EnableAccountDialogState extends ConsumerState<_EnableAccountDialog> {
  bool _submitting = false;
  bool _failed = false;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final identity = NativeAccountIdentity(widget.accountId);
    final key = AccountDisplayKey(
      kind: AccountKind.native,
      id: widget.accountId,
    );
    final action = ref
        .watch(accountsViewModelProvider)
        .asData
        ?.value
        .actions[key];
    final source = ref.watch(accountsStateProvider);
    final account = source.account(identity);
    final problem = source.stale
        ? l10n.accountsStateStale
        : source.failure?.message ??
              (source.loaded && account?.capabilities.edit != true
                  ? l10n.accountUnavailable
                  : null);
    final error =
        problem ??
        (_failed ? action?.message ?? l10n.studioFailureCodeInternal : null);
    final canEnable =
        !_submitting &&
        action?.pending != true &&
        problem == null &&
        source.loaded &&
        account?.capabilities.edit == true;
    return PopScope(
      canPop: !_submitting,
      child: AlertDialog(
        title: Text(account?.name ?? widget.accountId),
        content: error != null
            ? Text(error)
            : _submitting || (!source.loaded && problem == null)
            ? const LinearProgressIndicator()
            : null,
        actions: [
          TextButton(
            onPressed: _submitting ? null : () => Navigator.of(context).pop(),
            child: Text(l10n.commonCancel),
          ),
          FilledButton(
            onPressed: canEnable
                ? () => _enable(key, identity, account!, source)
                : null,
            child: Text(l10n.accountsEnableAccount),
          ),
        ],
      ),
    );
  }

  Future<void> _enable(
    AccountDisplayKey key,
    NativeAccountIdentity identity,
    AccountSummary displayed,
    AccountsState source,
  ) async {
    final route = ModalRoute.of(context);
    if (_submitting || route?.isCurrent != true) return;
    final latest = ref.read(accountsRepositoryProvider).state.value;
    final account = latest.account(identity);
    if (!latest.loaded ||
        latest.stale ||
        latest.stamp?.ownerEpoch != source.stamp?.ownerEpoch ||
        account?.name != displayed.name ||
        account?.capabilities.edit != true) {
      setState(() => _failed = true);
      return;
    }
    if (account?.nativeEnabled == true) {
      Navigator.of(context).pop(widget.accountId);
      return;
    }
    setState(() {
      _submitting = true;
      _failed = false;
    });
    final owner = ref.read(accountsViewModelProvider.notifier);
    owner.setStrings(accountStrings(AppLocalizations.of(context)));
    final saved = await owner.setEnabled(key, true, awaitConfirmation: true);
    if (!mounted) return;
    if (saved && route!.isCurrent) {
      Navigator.of(context).pop(widget.accountId);
    } else {
      setState(() {
        _submitting = false;
        _failed = !saved;
      });
    }
  }
}
