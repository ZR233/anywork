import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/app_graph.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/client_provider.dart';
import '../../shared/studio_driver_keys.dart';
import 'settings_common.dart';
import 'settings_remote_directory_dialog.dart';
import 'settings_ssh_password_dialog.dart';
import 'settings_ssh_server_dialog.dart';
import 'settings_ssh_server_row.dart';

class SshTab extends ConsumerStatefulWidget {
  const SshTab({super.key});

  @override
  ConsumerState<SshTab> createState() => _SshTabState();
}

class _SshTabState extends ConsumerState<SshTab> {
  List<SshServer>? _servers;
  final Map<String, SshConnectionView> _connections = {};
  final Map<String, SshServerOperation> _operations = {};
  final Map<String, String> _serverErrors = {};
  String? _error;
  bool? _mount;
  bool _saving = false;
  Future<void> _changeMount(bool value) async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final files = ref.read(appGraphProvider).desktopFiles!;
      await files.setEnabled(value);
      if (mounted) setState(() => _mount = value);
    } catch (e) {
      if (mounted) setState(() => _error = e.toString());
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  void initState() {
    super.initState();
    unawaited(_reload());
    final files = ref.read(appGraphProvider).desktopFiles;
    if (files != null) {
      unawaited(
        files.enabled().then<void>(
          (value) {
            if (mounted) setState(() => _mount = value);
          },
          onError: (Object e) {
            if (mounted) setState(() => _error = e.toString());
          },
        ),
      );
    }
  }

  Future<void> _reload() async {
    try {
      final servers = await ref
          .read(anyworkClientProvider)
          .remote
          .listSshServers();
      if (mounted) setState(() => _servers = servers);
    } catch (error) {
      if (mounted) setState(() => _error = error.toString());
    }
  }

  @override
  Widget build(BuildContext context) {
    final servers = _servers;
    return SettingsPane(
      header: SettingsHeader(
        title: context.l10n.settingsSshTitle,
        subtitle: context.l10n.settingsSshSubtitle,
        trailing: FilledButton.icon(
          key: StudioDriverKeys.sshAddServer,
          onPressed: () => _editServer(),
          icon: const Icon(Icons.add, size: 18),
          label: Text(context.l10n.settingsSshAdd),
        ),
      ),
      children: [
        if (_mount case final value?) ...[
          SettingsGroup(
            children: [
              SettingsToggleRow(
                icon: Icons.folder_shared_outlined,
                title: context.l10n.networkDriveEnabled,
                value: value,
                onChanged: (next) {
                  if (!_saving) unawaited(_changeMount(next));
                },
              ),
            ],
          ),
          const SizedBox(height: 16),
        ],
        if (_error case final error?) ...[
          SettingsInlineError(message: error),
          const SizedBox(height: 12),
        ],
        if (servers == null)
          const LinearProgressIndicator()
        else if (servers.isEmpty)
          SettingsEmptyMessage(
            icon: Icons.dns_outlined,
            title: context.l10n.settingsSshEmpty,
            body: context.l10n.settingsSshManagedByCore,
          )
        else
          SettingsGroup(
            children: [
              for (final server in servers)
                SshServerRow(
                  server: server,
                  connection: _connections[server.alias],
                  operation: _operations[server.alias],
                  error: _serverErrors[server.alias],
                  onTest: () => _test(server),
                  onReconnect: () => _reconnect(server),
                  onOpen: () => _openWorkspace(server),
                  onEdit: () => _runServerOperation(
                    server,
                    SshServerOperation.edit,
                    () => _editServer(server),
                  ),
                  onDelete: () => _deleteServer(server),
                ),
            ],
          ),
      ],
    );
  }

  Future<void> _runServerOperation(
    SshServer server,
    SshServerOperation operation,
    Future<void> Function() action,
  ) async {
    // Reserve synchronously: callbacks from the current frame can still be invoked twice.
    if (_operations.containsKey(server.alias)) return;
    setState(() {
      _operations[server.alias] = operation;
      _serverErrors.remove(server.alias);
    });
    try {
      await action();
    } catch (error) {
      if (mounted) {
        setState(() => _serverErrors[server.alias] = error.toString());
      }
    } finally {
      if (mounted) setState(() => _operations.remove(server.alias));
    }
  }

  Future<SshConnectionView?> _promptPassword(
    SshServer server, {
    String? initialError,
  }) async {
    if (!mounted) return null;
    final snapshot = await showDialog<SshConnectionView>(
      context: context,
      builder: (context) =>
          SshPasswordPromptDialog(server: server, initialError: initialError),
    );
    if (snapshot != null && mounted) {
      setState(() => _connections[server.alias] = snapshot);
      await _reload();
    }
    return snapshot;
  }

  Future<void> _test(SshServer server) =>
      _runServerOperation(server, SshServerOperation.test, () async {
        setState(() => _connections.remove(server.alias));
        try {
          final snapshot = await ref
              .read(anyworkClientProvider)
              .remote
              .testSshConnection(server.alias);
          if (mounted) setState(() => _connections[server.alias] = snapshot);
        } catch (error) {
          if (isSshAuthenticationError(error) &&
              sshPasswordAuthenticationOffered(error)) {
            // 探测失败且服务器接受密码时才提示，避免对免密主机强制弹框。
            await _promptPassword(server);
            return;
          }
          if (isSshAuthenticationError(error)) {
            if (mounted) {
              setState(
                () => _serverErrors[server.alias] =
                    context.l10n.settingsSshPasswordAuthUnavailable,
              );
            }
            return;
          }
          rethrow;
        }
      });

  Future<void> _reconnect(SshServer server) =>
      _runServerOperation(server, SshServerOperation.reconnect, () async {
        setState(() => _connections.remove(server.alias));
        try {
          final snapshot = await ref
              .read(anyworkClientProvider)
              .remote
              .reconnectSshServer(server.alias);
          if (mounted) setState(() => _connections[server.alias] = snapshot);
        } catch (error) {
          if (isSshAuthenticationError(error) &&
              sshPasswordAuthenticationOffered(error)) {
            // 探测失败且服务器接受密码时才提示，避免对免密主机强制弹框。
            await _promptPassword(server);
            return;
          }
          if (isSshAuthenticationError(error)) {
            if (mounted) {
              setState(
                () => _serverErrors[server.alias] =
                    context.l10n.settingsSshPasswordAuthUnavailable,
              );
            }
            return;
          }
          rethrow;
        }
      });

  Future<void> _editServer([SshServer? server]) async {
    final command = await showDialog<SaveSshServerCommand>(
      context: context,
      builder: (context) => SshServerDialog(
        server: server,
        onSave: (command) async {
          await ref.read(anyworkClientProvider).remote.saveSshServer(command);
        },
      ),
    );
    if (command == null || !mounted) return;
    setState(() => _error = null);
    if (server != null && mounted) {
      setState(() => _connections.remove(server.alias));
    }
    await _reload();
  }

  Future<void> _deleteServer(SshServer server) =>
      _runServerOperation(server, SshServerOperation.delete, () async {
        final confirmed = await showDialog<bool>(
          context: context,
          builder: (context) => AlertDialog(
            title: Text(context.l10n.settingsSshDeleteTitle),
            content: Text(context.l10n.settingsSshDeleteBody(server.alias)),
            actions: [
              TextButton(
                onPressed: () => Navigator.pop(context, false),
                child: Text(context.l10n.settingsCancel),
              ),
              FilledButton(
                key: StudioDriverKeys.sshDeleteConfirm,
                onPressed: () => Navigator.pop(context, true),
                child: Text(context.l10n.settingsSshDelete),
              ),
            ],
          ),
        );
        if (confirmed != true || !mounted) return;
        await ref
            .read(anyworkClientProvider)
            .remote
            .deleteSshServer(server.alias);
        if (mounted) setState(() => _connections.remove(server.alias));
        await _reload();
      });

  Future<void> _openWorkspace(SshServer server) =>
      _runServerOperation(server, SshServerOperation.open, () async {
        // 目录对话框自己处理认证失败；此处不再按“无密码/无 IdentityFile”预弹框。
        if (!mounted) return;
        await showDialog<String>(
          context: context,
          builder: (context) => RemoteDirectoryDialog(server: server),
        );
      });
}
