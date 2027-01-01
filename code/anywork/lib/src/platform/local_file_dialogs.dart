import 'dart:io';

import 'package:flutter/services.dart';
import 'package:pasteboard/pasteboard.dart';
import 'package:url_launcher/url_launcher.dart';

import 'local_file_paths.dart';

const _fileDialogs = MethodChannel('io.github.zr233.anywork/file_dialogs');

Future<List<String>> pickLocalAttachmentPaths({
  List<String> extensions = const [],
}) async {
  final paths = await _fileDialogs.invokeListMethod<String>(
    'pickFiles',
    extensions,
  );
  if (paths == null) throw StateError('File dialog returned no result.');
  return paths;
}

Future<String?> pickLocalProjectDirectory() =>
    _fileDialogs.invokeMethod<String>('pickDirectory');

Future<String?> pickLocalSavePath(String filename) async {
  final path = await _fileDialogs.invokeMethod<String>('saveFile', filename);
  if (path != null && !isAbsoluteLocalFilePath(path)) {
    throw StateError('保存位置不是绝对路径');
  }
  return path;
}

/// The native chooser owns overwrite confirmation. No bytes are read and no
/// file is created when the user cancels or the original display retires.
/// Returns the confirmed local path when written, or `null` if cancelled.
Future<String?> saveArchivedFile({
  required String filename,
  required Future<Uint8List> Function() readBytes,
  required bool Function() isActive,
}) async {
  if (!isActive()) return null;
  final path = await pickLocalSavePath(filename);
  if (path == null || !isActive()) return null;
  final bytes = await readBytes();
  if (!isActive()) return null;
  await File(path).writeAsBytes(bytes, flush: true);
  return path;
}

Future<void> _validateExistingLocalFile(
  String path, {
  required bool Function() isActive,
}) async {
  if (!isActive()) return;
  if (!isAbsoluteLocalFilePath(path)) throw StateError('本地文件来源不是绝对路径');
  if (!await File(path).exists()) throw StateError('原文件已不存在：$path');
}

Future<void> revealLocalFile(
  String path, {
  required bool Function() isActive,
}) async {
  await _validateExistingLocalFile(path, isActive: isActive);
  if (!isActive()) return;
  await _fileDialogs.invokeMethod<void>('revealFile', path);
}

Future<void> openLocalFile(
  String path, {
  required bool Function() isActive,
}) async {
  await _validateExistingLocalFile(path, isActive: isActive);
  if (!isActive()) return;
  await _fileDialogs.invokeMethod<void>('openFile', path);
}

/// Writes a file, not its path as text. A retired display must not replace
/// the user's clipboard after a delayed file operation.
Future<bool> copyLocalFileToClipboard(
  String path, {
  required bool Function() isActive,
}) async {
  await _validateExistingLocalFile(path, isActive: isActive);
  if (!isActive()) return false;
  if (!await Pasteboard.writeFiles([path])) {
    throw StateError('系统剪贴板拒绝或不支持复制该文件');
  }
  return true;
}

/// 选择一个本地可执行文件（例如官方 ACP server 程序）。
///
/// 复用同一个原生文件对话框通道，但不带扩展名过滤：ACP server 是不带后缀的可执行
/// 文件，按扩展名过滤会把它排除。用户取消时返回 null，不伪造路径。
Future<String?> pickLocalExecutablePath() async {
  final paths = await _fileDialogs.invokeListMethod<String>(
    'pickFiles',
    const [],
  );
  if (paths == null || paths.isEmpty) return null;
  return paths.first;
}

/// Only a verified desktop volume returned by the local runtime may be opened.
Future<void> openMountedDirectory(String path) async {
  if (!isAbsoluteLocalFilePath(path) ||
      !await launchUrl(
        localDirectoryUri(path),
        mode: LaunchMode.externalApplication,
      )) {
    throw StateError('Failed to open network drive');
  }
}
