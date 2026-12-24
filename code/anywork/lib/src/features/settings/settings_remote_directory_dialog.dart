import 'dart:async';

import 'package:anywork_client/anywork_client.dart' show RemoteActions;

import 'package:flutter/foundation.dart' show clampDouble;
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/client_provider.dart';
import '../../shared/studio_driver_keys.dart';
import 'settings_common.dart';
import 'settings_ssh_password_dialog.dart';

class RemoteDirectoryDialog extends ConsumerStatefulWidget {
  const RemoteDirectoryDialog({
    super.key,
    required this.server,
    this.onBack,
    this.active = true,
    this.showProjectNameField = false,
    this.forSettings = false,
  });

  final SshServer server;
  final VoidCallback? onBack;
  final bool active;
  final bool showProjectNameField;
  final bool forSettings;

  @override
  ConsumerState<RemoteDirectoryDialog> createState() =>
      _RemoteDirectoryDialogState();
}

class _RemoteDirectoryDialogState extends ConsumerState<RemoteDirectoryDialog> {
  late final TextEditingController _pathController;
  RemoteDirectoryListing? _listing;
  late final RemoteActions _remote;
  int _browseGeneration = 0;
  String? _error;
  bool _browsing = false;
  bool _opening = false;
  final _projectName = TextEditingController();
  bool _nameEdited = false;

  bool get _hasProjectNameField =>
      widget.showProjectNameField || widget.onBack != null;

  bool get _busy => _browsing || _opening;

  bool get _canOpen =>
      !_busy &&
      _listing != null &&
      _pathController.text.trim() == _listing!.path &&
      (!_hasProjectNameField || _projectName.text.trim().isNotEmpty);

  @override
  void initState() {
    super.initState();
    _pathController = TextEditingController();
    _remote = ref.read(anyworkClientProvider).remote;
    unawaited(_load(null));
  }

  @override
  void dispose() {
    _browseGeneration += 1;
    _releaseCursor(_listing?.nextCursor);
    _pathController.dispose();
    _projectName.dispose();
    super.dispose();
  }

  void _go() {
    if (_busy) return;
    final raw = _pathController.text.trim();
    if (raw.isEmpty) {
      setState(() => _error = context.l10n.settingsSshPathRequired);
      return;
    }
    if (!raw.startsWith('/')) {
      setState(() => _error = context.l10n.settingsSshPathAbsolute);
      return;
    }
    unawaited(_load(raw));
  }

  @override
  void didUpdateWidget(covariant RemoteDirectoryDialog oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.server.alias != widget.server.alias ||
        oldWidget.active != widget.active) {
      _browseGeneration += 1;
      _releaseCursor(_listing?.nextCursor, alias: oldWidget.server.alias);
      _listing = null;
      _browsing = false;
      if (widget.active) {
        final path = oldWidget.server.alias == widget.server.alias
            ? _pathController.text.trim()
            : '';
        unawaited(_load(path.isEmpty ? null : path));
      }
    }
  }

  void _releaseCursor(String? cursor, {String? alias}) {
    if (cursor == null) return;
    unawaited(
      _remote
          .closeRemoteDirectory(alias ?? widget.server.alias, cursor)
          .catchError((Object error, StackTrace stack) {
            FlutterError.reportError(
              FlutterErrorDetails(
                exception: error,
                stack: stack,
                context: ErrorDescription(
                  'releasing a remote directory cursor',
                ),
              ),
            );
          }),
    );
  }

  Future<void> _load(String? path, {String? cursor}) async {
    // 入口级串行 guard：pending 期间拒绝任何重复/冲突请求，
    // 不依赖下一帧的按钮禁用状态。
    if (_busy) return;
    final generation = ++_browseGeneration;
    final server = widget.server;
    final alias = server.alias;
    if (cursor == null) _releaseCursor(_listing?.nextCursor);
    setState(() {
      // 新请求开始后，旧 listing 不再是当前输入的已验证结果；即使请求
      // 失败，也不能让旧目录重新启用 Open。
      _listing = null;
      _browsing = true;
      _error = null;
      if (path != null) _pathController.text = path;
    });
    try {
      final listing = await _remote.browseRemoteDirectories(
        alias,
        path: path,
        cursor: cursor,
      );
      if (!mounted || generation != _browseGeneration) {
        _releaseCursor(listing.nextCursor, alias: alias);
        return;
      }
      if (!listing.path.startsWith('/')) {
        _releaseCursor(listing.nextCursor, alias: alias);
        setState(() {
          _browsing = false;
          _error = context.l10n.settingsSshPathAbsolute;
        });
        return;
      }
      setState(() {
        _listing = listing;
        if (!_nameEdited) {
          _projectName.text =
              listing.path
                  .split('/')
                  .where((part) => part.isNotEmpty)
                  .lastOrNull ??
              'remote-workspace';
        }
        _browsing = false;
        _pathController.text = listing.path;
      });
    } catch (error) {
      if (!mounted || generation != _browseGeneration) return;
      if (isSshAuthenticationError(error) &&
          sshPasswordAuthenticationOffered(error)) {
        // 浏览失败后才提示密码：服务器未提供密码认证时改为内联错误，不弹框。
        setState(() => _browsing = false);
        final snapshot = await showDialog<SshConnectionView>(
          context: context,
          builder: (context) => SshPasswordPromptDialog(
            server: server,
            initialError: error.toString(),
          ),
        );
        if (!mounted || generation != _browseGeneration) return;
        if (snapshot != null && snapshot.state == 'ready') {
          await _load(path);
          return;
        }
      } else if (isSshAuthenticationError(error)) {
        setState(() {
          _browsing = false;
          _error = context.l10n.settingsSshPasswordAuthUnavailable;
        });
        return;
      }
      setState(() {
        _browsing = false;
        _error = error.toString();
      });
    }
  }

  Future<void> _open() async {
    if (!_canOpen) return;
    final path = _listing?.path;
    if (path == null) return;
    setState(() {
      _opening = true;
      _error = null;
    });
    var opened = false;
    StudioProject? registered;
    try {
      final commands = ref.read(anyworkClientProvider).directoryCommands;
      final name = _hasProjectNameField ? _projectName.text.trim() : null;
      if (widget.forSettings) {
        registered = await commands.registerRemoteProject(
          widget.server.alias,
          path,
          name: name,
        );
        opened = true;
      } else {
        opened = await commands.openRemoteProject(
          widget.server.alias,
          path,
          name: name,
        );
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _opening = false;
          _error = error.toString();
        });
      }
      return;
    }
    if (!mounted) return;
    if (opened) {
      setState(() => _opening = false);
      Navigator.of(context).pop(registered);
    } else {
      setState(() {
        _opening = false;
        _error = context.l10n.settingsSshOpenFailed;
      });
    }
  }

  /// Cancel 关闭入口：在执行瞬间检查 `_opening`，即使拿到的是重建前的旧
  /// onPressed closure 也安全——返回/遮罩/Escape 走 PopScope 回调、Cancel 走这里，
  /// 都依赖同步字段而非下一次 rebuild。
  void _cancel() {
    if (_opening) return;
    if (widget.onBack case final back?) {
      back();
    } else {
      Navigator.of(context).pop();
    }
  }

  @override
  Widget build(BuildContext context) {
    final listing = _listing;
    final busy = _busy;
    return PopScope(
      canPop: !widget.active,
      onPopInvokedWithResult: (didPop, result) {
        if (!widget.active || didPop || _opening) return;
        Navigator.of(context).pop();
      },
      child: AlertDialog(
        key: StudioDriverKeys.sshDirectoryDialog,
        scrollable: true,
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(context.l10n.settingsSshChooseDirectory),
            const SizedBox(height: 4),
            Text(
              '${widget.server.username}@${widget.server.hostName}:${widget.server.port}',
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
                fontFamily: studioCodeFontFamily,
              ),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
          ],
        ),
        content: SizedBox(
          width: _dialogContentWidth(context),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _buildPathFieldRow(context, busy),
              if (busy && listing != null) ...[
                const SizedBox(height: 12),
                const LinearProgressIndicator(),
              ],
              const SizedBox(height: 12),
              _buildCurrentPathRow(context, listing, busy),
              const Divider(),
              _buildListingBody(listing, busy),
              if (listing?.nextCursor != null)
                Align(
                  alignment: Alignment.centerRight,
                  child: TextButton.icon(
                    key: const ValueKey('ssh-directory-next-page'),
                    onPressed: busy
                        ? null
                        : () => unawaited(
                            _load(listing!.path, cursor: listing.nextCursor),
                          ),
                    icon: const Icon(Icons.navigate_next),
                    label: Text(context.l10n.settingsSshNextPage),
                  ),
                ),
              if (_hasProjectNameField) ...[
                const SizedBox(height: 16),
                TextField(
                  key: const ValueKey('add-project-name'),
                  controller: _projectName,
                  enabled: !busy,
                  maxLength: 80,
                  decoration: InputDecoration(
                    labelText: context.l10n.settingsSshProjectName,
                    prefixIcon: const Icon(Icons.workspaces_outlined, size: 18),
                  ),
                  onChanged: (_) => setState(() => _nameEdited = true),
                ),
              ],
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: _opening ? null : _cancel,
            child: Text(
              _hasProjectNameField
                  ? context.l10n.sidebarBack
                  : context.l10n.settingsCancel,
            ),
          ),
          FilledButton.icon(
            key: StudioDriverKeys.sshOpenCurrentDirectory,
            onPressed: _canOpen ? () => unawaited(_open()) : null,
            icon: _opening
                ? const SizedBox.square(
                    dimension: 17,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  )
                : const Icon(Icons.folder_open_outlined, size: 17),
            label: Text(
              _hasProjectNameField
                  ? context.l10n.sidebarAddProject
                  : context.l10n.settingsSshOpenThisDirectory,
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildListingBody(RemoteDirectoryListing? listing, bool busy) {
    if (_error != null) {
      return SettingsInlineError(
        key: StudioDriverKeys.sshDirectoryError,
        message: _error!,
      );
    }
    if (listing == null) {
      return const Padding(
        padding: EdgeInsets.symmetric(vertical: 24),
        child: Center(child: CircularProgressIndicator()),
      );
    }
    if (listing.entries.isEmpty) {
      return SettingsEmptyMessage(
        key: StudioDriverKeys.sshDirectoryEmpty,
        icon: Icons.folder_open_outlined,
        title: context.l10n.settingsSshDirectoryEmpty,
        body: context.l10n.settingsSshDirectoryEmptyHint,
      );
    }
    // 目录浏览只在 body 内滚动，整体溢出由 AlertDialog(scrollable: true)
    // 处理；使用 box-backed scrolling content 以兼容 AlertDialog 的 intrinsic 测量。
    return ConstrainedBox(
      constraints: BoxConstraints(
        minHeight: 200,
        maxHeight: _directoryBodyMaxHeight(context),
      ),
      child: SingleChildScrollView(
        key: StudioDriverKeys.sshDirectoryList,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            for (final entry in listing.entries)
              ListTile(
                key: StudioDriverKeys.sshDirectoryEntry(entry.path),
                leading: const Icon(Icons.folder_outlined),
                title: Tooltip(
                  richMessage: TextSpan(
                    text: entry.path,
                    style: const TextStyle(fontFamily: studioCodeFontFamily),
                  ),
                  child: Text(
                    entry.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                dense: true,
                shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(6),
                ),
                onTap: busy ? null : () => _load(entry.path),
              ),
          ],
        ),
      ),
    );
  }

  /// 路径输入与 Go 在窄视口/放大文本下可换行堆叠，宽视口保持单行。
  Widget _buildPathFieldRow(BuildContext context, bool busy) {
    final stack = _dialogContentWidth(context) < 420;
    final field = TextField(
      key: StudioDriverKeys.sshDirectoryPathInput,
      controller: _pathController,
      style: const TextStyle(fontFamily: studioCodeFontFamily),
      decoration: InputDecoration(
        labelText: context.l10n.settingsSshDirectoryPathLabel,
        hintText: context.l10n.settingsSshDirectoryPathHint,
        prefixIcon: const Icon(Icons.route_outlined, size: 18),
      ),
      textInputAction: TextInputAction.go,
      onChanged: (_) {
        setState(() {
          if (_listing != null) _error = null;
        });
      },
      onSubmitted: (_) => _go(),
      enabled: !busy,
    );
    final go = FilledButton.tonal(
      key: StudioDriverKeys.sshDirectoryGo,
      onPressed: busy ? null : _go,
      child: Text(context.l10n.settingsSshGo),
    );
    if (stack) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          field,
          const SizedBox(height: 8),
          Align(alignment: Alignment.centerRight, child: go),
        ],
      );
    }
    return Row(
      children: [
        Expanded(child: field),
        const SizedBox(width: 8),
        go,
      ],
    );
  }

  Widget _buildCurrentPathRow(
    BuildContext context,
    RemoteDirectoryListing? listing,
    bool busy,
  ) {
    return Row(
      children: [
        IconButton(
          key: StudioDriverKeys.sshDirectoryUp,
          tooltip: context.l10n.settingsSshUp,
          onPressed: (busy || listing?.parent == null)
              ? null
              : () => _load(listing!.parent),
          icon: const Icon(Icons.arrow_upward),
        ),
        IconButton(
          key: const ValueKey('ssh-directory-refresh'),
          tooltip: context.l10n.sidebarRetry,
          onPressed: busy
              ? null
              : () => _load(
                  _pathController.text.trim().isEmpty
                      ? null
                      : _pathController.text.trim(),
                ),
          icon: const Icon(Icons.refresh),
        ),
        const SizedBox(width: 4),
        Expanded(
          child: SelectableText(
            listing?.path ?? '…',
            key: listing == null
                ? null
                : StudioDriverKeys.sshDirectoryCurrent(listing.path),
            style: context.text.bodyMedium?.copyWith(
              fontFamily: studioCodeFontFamily,
            ),
          ),
        ),
      ],
    );
  }

  /// 目录浏览视口高度上限：只约束列表本身，不约束内容总高度。整体溢出交给
  /// `AlertDialog(scrollable: true)` 滚动；actions 固定在底部，不会与 path 重叠。
  double _directoryBodyMaxHeight(BuildContext context) {
    final viewportHeight = MediaQuery.sizeOf(context).height;
    return clampDouble(viewportHeight * 0.42, 150.0, 340.0);
  }

  /// 内容宽度受 viewport 约束：窄窗口收缩，宽桌面保持合理宽度。
  double _dialogContentWidth(BuildContext context) {
    final viewport = MediaQuery.sizeOf(context);
    return clampDouble(viewport.width - 80.0, 0.0, 640.0);
  }
}
