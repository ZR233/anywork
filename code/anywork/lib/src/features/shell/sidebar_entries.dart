part of 'studio_shell.dart';

Future<bool?> _confirmThreadRemoval(
  BuildContext context,
  SessionDirectoryRow row, {
  required bool deleting,
  bool worktreeMissing = false,
}) {
  return showDialog<bool>(
    context: context,
    barrierDismissible: false,
    builder: (context) => ThreadDestructiveActionDialog(
      key: deleting ? StudioDriverKeys.deleteThreadDialog(row.threadId) : null,
      title: deleting
          ? context.l10n.sidebarDeleteSessionConfirmTitle(row.title)
          : context.l10n.sidebarArchiveSessionConfirmTitle,
      body: deleting
          ? context.l10n.sidebarDeleteSessionConfirmBody
          : worktreeMissing
          ? context.l10n.sidebarArchiveWorktreeMissingConfirmBody
          : context.l10n.sidebarArchiveSessionConfirmBody,
      actionLabel: deleting
          ? context.l10n.sidebarDeleteSessionConfirmAction
          : context.l10n.sidebarArchiveSessionConfirmAction,
      confirmKey: deleting
          ? StudioDriverKeys.deleteThreadConfirm(row.threadId)
          : StudioDriverKeys.archiveThreadConfirm,
      danger: deleting,
    ),
  );
}

/// 归档/删除的确认与执行；侧栏菜单与会话详情的工作树警示条共用同一条路径。
Future<void> removeThreadFromShell(
  BuildContext context,
  AnyworkClient client,
  SessionDirectoryRow row, {
  required bool deleting,
  VoidCallback? showActiveSessions,
  VoidCallback? onNavigate,
  bool Function()? ownsClient,
}) async {
  final commands = client.threadCommands;
  if (commands.isThreadRemovalPending(row.threadId)) return;
  final messenger = ScaffoldMessenger.of(context);
  final worktreeMissing = deleting
      ? false
      : await _threadWorktreeIsMissing(client, row);
  if (!context.mounted) return;
  final confirmed = await _confirmThreadRemoval(
    context,
    row,
    deleting: deleting,
    worktreeMissing: worktreeMissing,
  );
  if (confirmed != true || !context.mounted) return;
  if (ownsClient != null && !ownsClient()) return;
  if (commands.isThreadRemovalPending(row.threadId)) return;

  final l10n = context.l10n;
  showActiveSessions?.call();
  onNavigate?.call();

  Object? failure;
  try {
    await (deleting
        ? commands.deleteThread(row.threadId)
        : commands.archiveThread(row.threadId));
  } catch (error) {
    failure = error;
  }
  if (!messenger.mounted || client.isClosed) return;
  final String message;
  if (failure == null) {
    message = deleting
        ? l10n.sidebarDeleteSessionSucceeded(row.title)
        : l10n.sidebarArchiveSessionSucceeded(row.title);
  } else {
    final reason = context.mounted
        ? context.recoveryIssueFailureLabel(failure)
        : failure.toString();
    message = deleting
        ? l10n.sidebarDeleteSessionResultFailed(row.title, reason)
        : l10n.sidebarArchiveSessionResultFailed(row.title, reason);
  }
  messenger.showSnackBar(
    SnackBar(
      content: Text(message),
      behavior: SnackBarBehavior.floating,
      showCloseIcon: true,
      duration: Duration(seconds: failure == null ? 5 : 8),
    ),
  );
}

/// 归档说明需要知道受管目录是否已经不在；读取失败按「仍存在」处理。
Future<bool> _threadWorktreeIsMissing(
  AnyworkClient client,
  SessionDirectoryRow row,
) async {
  if (!row.workspaceMode.isWorktree || row.archived) return false;
  try {
    final status = await client.threadCommands.readThreadWorktreeStatus(
      row.threadId,
    );
    return status?.isMissing ?? false;
  } on Object {
    return false;
  }
}

class ThreadDestructiveActionDialog extends StatelessWidget {
  const ThreadDestructiveActionDialog({
    super.key,
    required this.title,
    required this.body,
    required this.actionLabel,
    required this.confirmKey,
    this.danger = false,
  });

  final String title;
  final String body;
  final String actionLabel;
  final Key confirmKey;
  final bool danger;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    void finish(bool confirmed) {
      if (ModalRoute.of(context)?.isCurrent == true) {
        Navigator.of(context).pop(confirmed);
      }
    }

    return AlertDialog(
      scrollable: true,
      title: Text(title),
      content: Text(body),
      actions: [
        TextButton(
          onPressed: () => finish(false),
          child: Text(context.l10n.commonCancel),
        ),
        FilledButton(
          key: confirmKey,
          style: danger
              ? FilledButton.styleFrom(
                  backgroundColor: colors.error,
                  foregroundColor: colors.onError,
                )
              : null,
          onPressed: () => finish(true),
          child: Text(actionLabel),
        ),
      ],
    );
  }
}

Future<void> _renameThreadFromSidebar(
  BuildContext context,
  AnyworkClient client,
  SessionDirectoryRow row,
) async {
  final title = await showDialog<String>(
    context: context,
    builder: (context) => _RenameThreadDialog(row: row),
  );
  if (title == null || !context.mounted) return;
  try {
    await client.threadCommands.renameThread(row.threadId, title);
  } on Object {
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(content: Text(context.l10n.sidebarRenameSessionFailed)),
    );
  }
}

class _RenameThreadDialog extends StatefulWidget {
  const _RenameThreadDialog({required this.row});

  final SessionDirectoryRow row;

  @override
  State<_RenameThreadDialog> createState() => _RenameThreadDialogState();
}

class _RenameThreadDialogState extends State<_RenameThreadDialog> {
  late final TextEditingController _controller = TextEditingController(
    text: widget.row.title,
  );
  String? _error;

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  void _submit() {
    final title = _controller.text.trim();
    if (title.isEmpty) {
      setState(() => _error = context.l10n.sidebarRenameSessionEmpty);
      return;
    }
    if (title.runes.length > 80) {
      setState(() => _error = context.l10n.sidebarRenameSessionTooLong);
      return;
    }
    Navigator.of(context).pop(title);
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      key: StudioDriverKeys.renameThreadDialog(widget.row.threadId),
      title: Text(context.l10n.sidebarRenameSessionTitle),
      content: TextField(
        key: StudioDriverKeys.renameThreadInput(widget.row.threadId),
        controller: _controller,
        autofocus: true,
        maxLength: 80,
        textInputAction: TextInputAction.done,
        onSubmitted: (_) => _submit(),
        decoration: InputDecoration(
          labelText: context.l10n.sidebarRenameSessionInput,
          errorText: _error,
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text(context.l10n.commonCancel),
        ),
        FilledButton(
          key: StudioDriverKeys.renameThreadSave(widget.row.threadId),
          onPressed: _submit,
          child: Text(context.l10n.commonSave),
        ),
      ],
    );
  }
}
