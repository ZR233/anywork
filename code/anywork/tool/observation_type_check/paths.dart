/// Path defaults for the observation type check.
library;

import 'dart:io';

/// The real `code/anywork_client` package root.
///
/// The tool lives in `code/anywork/tool/observation_type_check`, so the client
/// package is its sibling. The check must analyze that package context, not the
/// Flutter app context, because the observation DTOs live in the client package.
String defaultClientRoot() {
  final toolDir = File.fromUri(Platform.script).parent;
  final appRoot = toolDir.parent.parent;
  return '${appRoot.parent.path}/anywork_client';
}

/// Temporary analysis units stay inside the client package so the analyzer keeps
/// them in that package context; `build/` is not excluded there.
String defaultWorkspace(String clientRoot) =>
    '$clientRoot/build/observation_type_check';
