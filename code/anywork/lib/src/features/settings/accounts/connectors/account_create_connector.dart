import 'package:flutter/widgets.dart';

import '../state/account_view_state.dart';
import 'account_editor_connector.dart';

class AccountCreateConnector extends StatelessWidget {
  const AccountCreateConnector({
    required this.entry,
    this.guided = false,
    this.deepSeek = false,
    super.key,
  });
  final AccountEditorEntryKey entry;
  final bool guided;
  final bool deepSeek;

  @override
  Widget build(BuildContext context) => AccountEditorEntryConnector(
    key: ValueKey(entry),
    entry: entry,
    guided: guided,
    deepSeek: deepSeek,
  );
}
