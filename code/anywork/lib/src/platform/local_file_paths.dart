import 'dart:io';

import 'package:path/path.dart' as p;

/// Application rules for local file paths on the current device. General path
/// spelling, joining and absolute-path checks stay with the official
/// `package:path` context; this module only owns policy shared by Dart callers.
bool isAbsoluteLocalFilePath(String path, {p.Context? context}) {
  final effective = context ?? p.context;
  if (path.isEmpty || path.contains('\u0000')) return false;
  return effective.isAbsolute(path);
}

/// Builds a directory URI for an external launcher. Native file I/O and Shell
/// actions stay behind the platform channel; this only covers the URI boundary.
Uri localDirectoryUri(String path, {bool? windows}) {
  return Uri.directory(path, windows: windows ?? Platform.isWindows);
}

/// Decodes a workspace document link once without collapsing link/.. before the
/// target OS sees it. This is a workspace-relative document rule, not a device
/// absolute path parser.
String? workspaceLinkPath(String value) {
  if (value.isEmpty || value.length > 8192 || value.startsWith('//')) {
    return null;
  }
  // Strip URI suffixes before decoding so %3F and %23 remain filename data.
  final suffix = value.indexOf(RegExp(r'[?#]'));
  var path = suffix < 0 ? value : value.substring(0, suffix);
  if (path.startsWith('file:///')) {
    path = path.substring(7);
  } else if (RegExp(r'^[A-Za-z][A-Za-z0-9+.-]*:').hasMatch(path)) {
    return null;
  }
  if (path.isEmpty ||
      RegExp(r'%(2f|5c|00)', caseSensitive: false).hasMatch(path)) {
    return null;
  }
  try {
    // decodeComponent accepts ASCII only. Markdown can mix literal Unicode
    // with escaped UTF-8 and spaces in the same path segment.
    if (path.contains('%')) {
      path = path.replaceAllMapped(
        RegExp(r'[\x00-\x7f]+'),
        (run) => Uri.decodeComponent(run[0]!),
      );
    }
  } on FormatException {
    return null;
  } on ArgumentError {
    return null;
  }
  if (path.startsWith('//') ||
      path.contains('\\') ||
      path.contains(':') ||
      RegExp(r'[\x00-\x1F\x7F]').hasMatch(path)) {
    return null;
  }
  return path;
}
