// Runs through cargo xtask verify-client with anywork's locked analyzer.
// This is a syntax boundary check; runtime ownership is proved by the Client
// and adapter suites, rather than inferred from identifier spelling.
import 'dart:io';

import 'package:analyzer/dart/analysis/results.dart';
import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/visitor.dart';

void main(List<String> arguments) {
  final flag = arguments.isNotEmpty && arguments.first.startsWith('--')
      ? arguments.first
      : null;
  final rest = flag != null ? arguments.skip(1).toList() : arguments;
  if (rest.length != 1 ||
      (flag != null && flag != '--ui-closure' && flag != '--all')) {
    stderr.writeln(
      'usage: client_boundary_check.dart [--ui-closure | --all] <workspace-root>',
    );
    exitCode = 64;
    return;
  }
  final root = Directory(Directory(rest.single).resolveSymbolicLinksSync());
  final parsedCache = <String, ParseStringResult>{};
  if (flag == '--ui-closure') {
    _runUiImportClosure(root, parsedCache: parsedCache);
    return;
  }
  _runClientBoundary(root, parsedCache: parsedCache);
  if (flag == '--all' && exitCode == 0) {
    _runUiImportClosure(root, parsedCache: parsedCache);
  }
}

void _runClientBoundary(
  Directory root, {
  Map<String, ParseStringResult>? parsedCache,
}) {
  final client = Directory('${root.path}/code/anywork_client/lib');
  final app = Directory('${root.path}/code/anywork/lib');
  final previews = Directory('${root.path}/code/anywork_previews/lib');
  final diagnostics = <String>[];
  final pureWidgets = <String>[];
  var checked = 0;
  for (final directory in [client, app, previews]) {
    if (!directory.existsSync()) {
      diagnostics.add(
        'required source directory is missing: ${directory.path}',
      );
      continue;
    }
    final files =
        directory
            .listSync(recursive: true, followLinks: false)
            .whereType<File>()
            .where((file) => _isHandwrittenDart(file.path))
            .toList()
          ..sort((a, b) => a.path.compareTo(b.path));
    for (final file in files) {
      final source = file.readAsStringSync();
      final relative = _normalized(file.absolute.path)
          .substring(_normalized(root.path).length + 1);
      final parsed = parseString(
        content: source,
        path: relative,
        throwIfDiagnostics: false,
      );
      parsedCache?[relative] = parsed;
      if (relative.startsWith(_sharedWidgetsRoot)) pureWidgets.add(relative);
      diagnostics.addAll(
        _checkParsedClientSource(
          path: relative,
          source: source,
          parsed: parsed,
        ).map((diagnostic) => diagnostic.toString()),
      );
      checked++;
    }
  }
  if (checked == 0) {
    diagnostics.add('Client boundary check discovered no Dart source files');
  }
  diagnostics.addAll(
    checkPureWidgetImportClosure(
      entries: pureWidgets,
      read: (relative) {
        final file = File('${root.path}/$relative');
        return file.existsSync() ? file.readAsStringSync() : null;
      },
      parsedCache: parsedCache,
    ).map((diagnostic) => diagnostic.toString()),
  );
  if (diagnostics.isNotEmpty) {
    stderr.writeln(diagnostics.join('\n'));
    stderr.writeln(
      'Client boundary check failed (${diagnostics.length} errors)',
    );
    exitCode = 1;
    return;
  }
  stdout.writeln('Client boundary check passed ($checked source files)');
}

void _runUiImportClosure(
  Directory root, {
  Map<String, ParseStringResult>? parsedCache,
}) {
  final ui = Directory('${root.path}/code/anywork/test/ui');
  if (!ui.existsSync()) {
    stderr.writeln('required UI test directory is missing: ${ui.path}');
    exitCode = 1;
    return;
  }
  final entries =
      ui
          .listSync(recursive: true, followLinks: false)
          .whereType<File>()
          .map((file) => _normalized(file.absolute.path))
          .where(
            (path) =>
                path.endsWith('_test.dart') ||
                path.endsWith('/flutter_test_config.dart'),
          )
          .map((path) => path.substring(_normalized(root.path).length + 1))
          .toList()
        ..sort();
  if (entries.isEmpty) {
    stderr.writeln('UI import closure discovered no test/ui entries');
    exitCode = 1;
    return;
  }
  final cache = <String, String?>{};
  String? read(String relative) {
    if (cache.containsKey(relative)) return cache[relative];
    final file = File('${root.path}/$relative');
    final source = file.existsSync() ? file.readAsStringSync() : null;
    cache[relative] = source;
    return source;
  }

  final diagnostics = checkUiImportClosure(
    entries: entries,
    read: read,
    parsedCache: parsedCache,
  );
  if (diagnostics.isNotEmpty) {
    stderr.writeln(diagnostics.join('\n'));
    stderr.writeln(
      'UI import closure check failed (${diagnostics.length} errors)',
    );
    exitCode = 1;
    return;
  }
  stdout.writeln(
    'UI import closure check passed (${entries.length} test entries)',
  );
}

/// Parses one source file with exactly the rules used by verify-client.
/// Fixture tests call this entrypoint with forbidden Dart syntax, so a rule
/// cannot pass its own tests merely by matching a diagnostic message string.
List<ClientBoundaryDiagnostic> checkClientSource({
  required String path,
  required String source,
}) {
  path = _normalized(path);
  final parsed = parseString(
    content: source,
    path: path,
    throwIfDiagnostics: false,
  );
  return _checkParsedClientSource(path: path, source: source, parsed: parsed);
}

List<ClientBoundaryDiagnostic> _checkParsedClientSource({
  required String path,
  required String source,
  required ParseStringResult parsed,
}) {
  final diagnostics = <ClientBoundaryDiagnostic>[];
  void report(int offset, String rule, String message) {
    final location = parsed.lineInfo.getLocation(offset);
    diagnostics.add(
      ClientBoundaryDiagnostic(
        path: path,
        line: location.lineNumber,
        column: location.columnNumber,
        rule: rule,
        message: message,
      ),
    );
  }

  for (final error in parsed.errors) {
    report(error.offset, 'SYNTAX', error.message);
  }
  parsed.unit.accept(
    _BoundaryVisitor(
      path: path,
      source: source,
      report: report,
      isClient: path.startsWith('code/anywork_client/lib/'),
    ),
  );
  return List.unmodifiable(diagnostics);
}

final class ClientBoundaryDiagnostic {
  const ClientBoundaryDiagnostic({
    required this.path,
    required this.line,
    required this.column,
    required this.rule,
    required this.message,
  });
  final String path;
  final int line;
  final int column;
  final String rule;
  final String message;

  @override
  String toString() => '$path:$line:$column: [$rule] $message';
}

String _normalized(String path) => path.replaceAll('\\', '/');

const _accountsRoot = 'code/anywork/lib/src/features/settings/accounts/';
const _acpRoot = 'code/anywork/lib/src/features/conversation/acp/';
const _conversationWorkspaceRoot =
    'code/anywork/lib/src/features/conversation/workspace/';

// Normalize package and relative imports to the same source boundary. This
// does not resolve symbols or infer ownership from a type's name.
String _sourcePath(String from, String uri) {
  if (uri.startsWith('package:anywork_previews/')) {
    return Uri.parse(
      uri.replaceFirst(
        'package:anywork_previews/',
        'code/anywork_previews/lib/',
      ),
    ).normalizePath().toString();
  }
  if (uri.startsWith('package:anywork/')) {
    return Uri.parse(uri.replaceFirst('package:anywork/', 'code/anywork/lib/'))
        .normalizePath()
        .toString();
  }
  return Uri(path: from).resolve(uri).toString();
}

final class _ParsedUiFile {
  const _ParsedUiFile({required this.errors, required this.uris});

  final List<({int line, int column, String message})> errors;
  final List<({int line, int column, String uri})> uris;
}

/// Reachable import/export/part graph from `test/ui` entries. Fixture tests
/// inject the same walk used by `verify-gui --ui-closure`.
List<ClientBoundaryDiagnostic> checkUiImportClosure({
  required Iterable<String> entries,
  required String? Function(String path) read,
  Map<String, ParseStringResult>? parsedCache,
}) => _checkImportClosure(
  entries: entries,
  read: read,
  parsedCache: parsedCache,
  forbiddenUri: _isForbiddenUiUri,
  forbiddenPath: _isForbiddenUiPath,
  rule: 'UI-FRB',
  contract: 'UI test closure must not reach FRB/Rust',
);

/// Checks the full local dependency graph of shared pure Widgets, including
/// theme helpers, conditional exports and parts, with the same AST walker.
List<ClientBoundaryDiagnostic> checkPureWidgetImportClosure({
  required Iterable<String> entries,
  required String? Function(String path) read,
  Map<String, ParseStringResult>? parsedCache,
}) => _checkImportClosure(
  entries: entries,
  read: read,
  parsedCache: parsedCache,
  forbiddenUri: _isBusinessOrPlatformUri,
  forbiddenPath: (path) => !_isPureWidgetDependencyPath(path),
  rule: 'UI-02',
  contract:
      'Shared Widget closure must only reach pure presentation dependencies',
);

List<ClientBoundaryDiagnostic> _checkImportClosure({
  required Iterable<String> entries,
  required String? Function(String path) read,
  required bool Function(String uri) forbiddenUri,
  required bool Function(String path) forbiddenPath,
  required String rule,
  required String contract,
  Map<String, ParseStringResult>? parsedCache,
}) {
  final diagnostics = <ClientBoundaryDiagnostic>[];
  final parsedUiCache = <String, _ParsedUiFile?>{};
  final verifiedClean = <String>{};

  _ParsedUiFile? loadUiFile(String path) {
    if (parsedUiCache.containsKey(path)) return parsedUiCache[path];
    var parsed = parsedCache?[path];
    if (parsed == null) {
      final source = read(path);
      if (source == null) {
        parsedUiCache[path] = null;
        return null;
      }
      parsed = parseString(
        content: source,
        path: path,
        throwIfDiagnostics: false,
      );
    }
    final lineInfo = parsed.lineInfo;
    final errors = <({int line, int column, String message})>[
      for (final error in parsed.errors)
        () {
          final location = lineInfo.getLocation(error.offset);
          return (
            line: location.lineNumber,
            column: location.columnNumber,
            message: error.message,
          );
        }(),
    ];
    final uris = <({int line, int column, String uri})>[];
    parsed.unit.accept(
      _UiImportVisitor(
        onUri: (offset, uri) {
          final location = lineInfo.getLocation(offset);
          uris.add((
            line: location.lineNumber,
            column: location.columnNumber,
            uri: uri,
          ));
        },
        onPartOf: (offset, uri) {
          if (uri == null) return;
          final location = lineInfo.getLocation(offset);
          uris.add((
            line: location.lineNumber,
            column: location.columnNumber,
            uri: uri,
          ));
        },
      ),
    );
    final result = _ParsedUiFile(
      errors: List.unmodifiable(errors),
      uris: List.unmodifiable(uris),
    );
    parsedUiCache[path] = result;
    return result;
  }

  for (final entry in entries) {
    final visited = <String>{};
    final onStack = <String>{};

    ({bool hasError, bool hitOnStack}) walk(String path, List<String> chain) {
      if (onStack.contains(path)) return (hasError: false, hitOnStack: true);
      if (verifiedClean.contains(path) || !visited.add(path)) {
        return (hasError: false, hitOnStack: false);
      }
      final parsed = loadUiFile(path);
      if (parsed == null) {
        if (_isUiFollowedPath(path)) {
          diagnostics.add(
            ClientBoundaryDiagnostic(
              path: path,
              line: 1,
              column: 1,
              rule: rule,
              message:
                  'reachable Dart source is missing: $path '
                  '(from ${[...chain, path].join(' -> ')})',
            ),
          );
          return (hasError: true, hitOnStack: false);
        }
        return (hasError: false, hitOnStack: false);
      }

      onStack.add(path);
      var hasError = false;
      var hitOnStack = false;
      void report(int line, int column, String message) {
        hasError = true;
        diagnostics.add(
          ClientBoundaryDiagnostic(
            path: path,
            line: line,
            column: column,
            rule: rule,
            message: message,
          ),
        );
      }

      for (final error in parsed.errors) {
        report(error.line, error.column, error.message);
      }
      final trail = [...chain, path].join(' -> ');
      final nextChain = [...chain, path];
      for (final directive in parsed.uris) {
        final uri = directive.uri;
        if (forbiddenUri(uri)) {
          report(
            directive.line,
            directive.column,
            '$contract: $uri (from $trail)',
          );
          continue;
        }
        if (!_isFollowedUiUri(uri)) continue;
        final resolved = _normalized(_sourcePath(path, uri));
        if (forbiddenPath(resolved)) {
          report(
            directive.line,
            directive.column,
            '$contract: $uri (from $trail)',
          );
          continue;
        }
        if (_isUiFollowedPath(resolved)) {
          final sub = walk(resolved, nextChain);
          hasError = hasError || sub.hasError;
          hitOnStack = hitOnStack || sub.hitOnStack;
        }
      }
      onStack.remove(path);
      if (!hasError && !hitOnStack) {
        verifiedClean.add(path);
      }
      return (hasError: hasError, hitOnStack: hitOnStack);
    }

    walk(_normalized(entry), const []);
  }
  return List.unmodifiable(diagnostics);
}

bool _isForbiddenUiUri(String uri) =>
    uri.startsWith('package:flutter_rust_bridge') ||
    uri.contains('/src/rust/') ||
    uri.contains('frb_generated') ||
    uri.contains('RustLib');

bool _isForbiddenUiPath(String path) =>
    path.contains('/lib/src/rust/') || path.contains('/infrastructure/frb/');

bool _isFollowedUiUri(String uri) =>
    uri.startsWith('package:anywork/') ||
    uri.startsWith('package:anywork_previews/') ||
    !(uri.startsWith('package:') || uri.startsWith('dart:'));

bool _isUiFollowedPath(String path) =>
    path.startsWith('code/anywork/lib/') ||
    path.startsWith('code/anywork_previews/lib/') ||
    path.startsWith('code/anywork/test/');

const _sharedWidgetsRoot = 'code/anywork/lib/src/shared/widgets/';

bool _isBusinessOrPlatformUri(String uri) =>
    uri.startsWith('package:anywork_client/') ||
    _isForbiddenUiUri(uri) ||
    const [
      'riverpod',
      'flutter_riverpod',
      'riverpod_annotation',
      'provider',
      'nativeapi',
      'nativeapi_flutter',
    ].any((package) => uri.startsWith('package:$package/')) ||
    const {'dart:io', 'dart:ffi', 'dart:isolate'}.contains(uri);

bool _isPureWidgetDependencyPath(String path) =>
    path.startsWith(_sharedWidgetsRoot) ||
    path.startsWith('code/anywork/lib/src/l10n/') ||
    path.startsWith('code/anywork/lib/src/app/theme/') ||
    path.startsWith('${_accountsRoot}state/') ||
    path.startsWith('${_acpRoot}state/');

bool _isAccountPresentation(String path) =>
    path == '${_accountsRoot}accounts_views.dart' ||
    const [
      'state/',
      'views/',
      'widgets/',
      'previews/',
    ].any((directory) => path.startsWith('$_accountsRoot$directory'));

bool _isAcpPresentation(String path) =>
    path == '${_acpRoot}acp_views.dart' ||
    const [
      'state/',
      'views/',
      'widgets/',
      'previews/',
    ].any((directory) => path.startsWith('$_acpRoot$directory'));

bool _isHandwrittenDart(String path) {
  path = _normalized(path);
  return path.endsWith('.dart') &&
      !path.endsWith('.g.dart') &&
      !path.endsWith('.freezed.dart') &&
      !path.contains('/lib/src/rust/') &&
      !path.contains('/lib/l10n/app_localizations');
}

typedef _Report = void Function(int offset, String rule, String message);

final class _BoundaryVisitor extends RecursiveAstVisitor<void> {
  _BoundaryVisitor({
    required this.path,
    required this.source,
    required this.report,
    required this.isClient,
  });

  final String path;
  final String source;
  final _Report report;
  final bool isClient;
  final _classes = <ClassDeclaration>[];

  // Development previews retain their feature's presentation rules after
  // moving out of the production package. Diagnostics still use the real path.
  String get applicationPath =>
      path.replaceFirst('code/anywork_previews/lib/', 'code/anywork/lib/');

  bool get isFeature =>
      applicationPath.startsWith('code/anywork/lib/src/features/');
  bool get isProvider =>
      path.startsWith('code/anywork/lib/src/presentation/providers/');

  // This checker is intentionally syntactic. The sole asynchronous lease
  // binding may request closure only of the UI child it creates locally; the
  // scope itself retains and joins cleanup. Other callbacks cannot borrow this
  // exception to close an application owner or run arbitrary side effects.
  bool _isOwnedUiScopeDisposal(MethodInvocation call, AstNode argument) {
    if (path !=
            'code/anywork/lib/src/presentation/providers/use_client_resource.dart' ||
        call.methodName.name != 'onDispose' ||
        argument.toSource() != 'scope.requestClose') {
      return false;
    }
    final function = call.thisOrAncestorOfType<FunctionDeclaration>();
    if (function == null || function.name.lexeme != 'useClientResource') {
      return false;
    }
    final body = function.functionExpression.body;
    if (body is! BlockFunctionBody ||
        call.parent is! ExpressionStatement ||
        !identical(call.parent?.parent, body.block)) {
      return false;
    }
    for (final statement in body.block.statements) {
      if (statement is! VariableDeclarationStatement ||
          statement.offset >= call.offset ||
          statement.variables.keyword?.lexeme != 'final') {
        continue;
      }
      for (final variable in statement.variables.variables) {
        if (variable.name.lexeme == 'scope' &&
            variable.initializer?.toSource() ==
                'ref.watch(appGraphProvider).uiResources.child(owner)') {
          return true;
        }
      }
    }
    return false;
  }

  bool get isCommand =>
      path.contains('/commands/') || path.endsWith('_commands.dart');
  bool get isAccountFeature => applicationPath.startsWith(_accountsRoot);
  bool get isAccountPresentation => _isAccountPresentation(applicationPath);
  bool get isAccountState => path.startsWith('${_accountsRoot}state/');
  bool get isAccountViewModel =>
      path.startsWith('${_accountsRoot}view_models/');
  bool get isAcpFeature => applicationPath.startsWith(_acpRoot);
  bool get isAcpPresentation => _isAcpPresentation(applicationPath);
  bool get isAcpState => path.startsWith('${_acpRoot}state/');
  bool get isAcpViewModel => path.startsWith('${_acpRoot}view_models/');
  bool get isSharedWidget => applicationPath.startsWith(_sharedWidgetsRoot);

  @override
  void visitImportDirective(ImportDirective node) {
    _checkUri(node.uri);
    for (final configuration in node.configurations) {
      _checkUri(configuration.uri);
    }
    super.visitImportDirective(node);
  }

  @override
  void visitExportDirective(ExportDirective node) {
    _checkUri(node.uri);
    for (final configuration in node.configurations) {
      _checkUri(configuration.uri);
    }
    super.visitExportDirective(node);
  }

  @override
  void visitPartDirective(PartDirective node) {
    final uri = node.uri.stringValue ?? '';
    if ((isAccountFeature || isAcpFeature || isSharedWidget) &&
        !uri.endsWith('.g.dart') &&
        !uri.endsWith('.freezed.dart')) {
      report(
        node.offset,
        'UI-02',
        'Feature MVVM modules use imports; only generator-owned parts are allowed',
      );
    }
    super.visitPartDirective(node);
  }

  @override
  void visitPartOfDirective(PartOfDirective node) {
    // Generated files are excluded by the source walker, so a handwritten
    // part cannot evade the dependency boundary of its owning library.
    if ((isAccountFeature || isAcpFeature || isSharedWidget) &&
        _isHandwrittenDart(path)) {
      report(
        node.offset,
        'UI-02',
        'Feature MVVM modules cannot be handwritten parts',
      );
    }
    super.visitPartOfDirective(node);
  }

  void _checkUri(StringLiteral literal) {
    final uri = literal.stringValue;
    if (uri == null) return;
    final resolved = _sourcePath(path, uri);
    if (isSharedWidget &&
        (_isBusinessOrPlatformUri(uri) ||
            (_isFollowedUiUri(uri) &&
                !_isPureWidgetDependencyPath(resolved)))) {
      report(
        literal.offset,
        'UI-02',
        'Shared Widgets may only depend on pure presentation: $uri',
      );
    }
    if (isClient &&
        uri.startsWith('package:') &&
        !uri.startsWith('package:anywork_client/')) {
      report(
        literal.offset,
        'OWN-01',
        'Client may only import Dart SDK or itself: $uri',
      );
    }
    if (!isClient && uri.contains('package:anywork_client/src/')) {
      report(
        literal.offset,
        'OWN-01',
        'App must use the public Client API: $uri',
      );
    }
    if (isFeature &&
        (resolved.contains('/data/frb/') ||
            resolved.contains('/data/bridge/') ||
            resolved.contains('/infrastructure/') ||
            resolved.contains('/src/rust/') ||
            uri.startsWith('package:flutter_rust_bridge/') ||
            uri.endsWith('_ports.dart'))) {
      report(
        literal.offset,
        'OWN-01',
        'Feature must use Client queries/actions, not transport: $uri',
      );
    }
    if (applicationPath.startsWith(
          'code/anywork/lib/src/features/conversation/timeline/tools/',
        ) &&
        ((uri.startsWith('package:anywork_client/') &&
                uri != 'package:anywork_client/models.dart') ||
            uri.startsWith('package:flutter_rust_bridge/') ||
            const [
              'riverpod',
              'flutter_riverpod',
              'riverpod_annotation',
              'provider',
            ].any((package) => uri.startsWith('package:$package/')) ||
            resolved.contains('/connectors/') ||
            resolved.contains('/view_models/') ||
            resolved.startsWith(_acpRoot) ||
            const {'dart:io', 'dart:ffi', 'dart:isolate'}.contains(uri))) {
      report(
        literal.offset,
        'UI-02',
        'Timeline tool presentation/adapters must not depend on ACP, ViewModels, connectors, or platform owners: $uri',
      );
    }
    if (isAccountPresentation) {
      final appDependency = resolved.startsWith('code/anywork/lib/');
      final pureAppDependency =
          _isAccountPresentation(resolved) ||
          resolved.startsWith('code/anywork/lib/src/l10n/') ||
          resolved.startsWith('code/anywork/lib/src/app/theme/') ||
          resolved.startsWith(_sharedWidgetsRoot) ||
          resolved == 'code/anywork/lib/src/shared/billing/cost_format.dart';
      if ((_isBusinessOrPlatformUri(uri) &&
              uri != 'package:anywork_client/models.dart') ||
          (appDependency && !pureAppDependency)) {
        report(
          literal.offset,
          'UI-02',
          'Account presentation/preview must not depend on business or platform owners: $uri',
        );
      }
    }
    if (isAccountState &&
        (uri.startsWith('package:flutter/') ||
            uri.startsWith('package:material_ui/') ||
            uri.startsWith('package:cupertino_ui/') ||
            resolved.startsWith('code/anywork/lib/src/l10n/') ||
            resolved.startsWith('code/anywork/lib/src/app/theme/') ||
            resolved.startsWith(_sharedWidgetsRoot) ||
            (resolved.startsWith(_accountsRoot) &&
                !resolved.startsWith('${_accountsRoot}state/')))) {
      report(
        literal.offset,
        'UI-02',
        'Account presentation values cannot depend on Widgets or UI controllers: $uri',
      );
    }
    if (isAccountViewModel &&
        ((uri.startsWith('package:flutter/') &&
                uri != 'package:flutter/foundation.dart') ||
            uri.startsWith('package:material_ui/') ||
            uri.startsWith('package:cupertino_ui/') ||
            uri.startsWith('package:flutter_riverpod/') ||
            resolved.startsWith(_sharedWidgetsRoot) ||
            resolved == '${_accountsRoot}accounts_views.dart' ||
            const ['views/', 'widgets/', 'connectors/', 'previews/'].any(
              (directory) => resolved.startsWith('$_accountsRoot$directory'),
            ) ||
            resolved.startsWith('code/anywork/lib/src/app/') ||
            const {'dart:io', 'dart:ffi'}.contains(uri))) {
      report(
        literal.offset,
        'UI-02',
        'Account ViewModel uses domain APIs and injected providers, not Widgets or adapters: $uri',
      );
    }
    final isSharedWorkspace = path.startsWith(_conversationWorkspaceRoot);
    if (isAcpPresentation || isSharedWorkspace) {
      final appDependency = resolved.startsWith('code/anywork/lib/');
      final pureAppDependency =
          (isAcpPresentation && _isAcpPresentation(resolved)) ||
          resolved.startsWith(_conversationWorkspaceRoot) ||
          resolved.startsWith('code/anywork/lib/src/l10n/') ||
          resolved.startsWith('code/anywork/lib/src/app/theme/') ||
          resolved.startsWith('code/anywork/lib/src/shared/') ||
          resolved.startsWith(
            'code/anywork/lib/src/features/conversation/timeline/state/',
          ) ||
          resolved.startsWith(
            'code/anywork/lib/src/features/conversation/timeline/widgets/',
          ) ||
          resolved.startsWith(
            'code/anywork/lib/src/features/conversation/timeline/tools/',
          ) ||
          resolved.startsWith(
            'code/anywork/lib/src/features/conversation/interactions/widgets/',
          ) ||
          resolved ==
              'code/anywork/lib/src/features/conversation/composer/views/composer_dock_view.dart' ||
          resolved ==
              'code/anywork/lib/src/features/conversation/composer/state/start_backend_view_state.dart' ||
          resolved ==
              'code/anywork/lib/src/features/conversation/composer/views/start_model_selector_view.dart' ||
          resolved ==
              'code/anywork/lib/src/features/conversation/composer/widgets/composer_attachments.dart' ||
          resolved ==
              'code/anywork/lib/src/features/conversation/composer/widgets/multiline_enter_shortcuts.dart' ||
          resolved ==
              'code/anywork/lib/src/features/conversation/composer/widgets/composer_paste_action.dart' ||
          resolved ==
              'code/anywork/lib/src/features/status/status_bar_item.dart' ||
          resolved ==
              'code/anywork/lib/src/features/status/status_bar_layout.dart';
      final businessPackage =
          (uri.startsWith('package:anywork_client/') &&
              uri != 'package:anywork_client/models.dart') ||
          uri.startsWith('package:flutter_rust_bridge/') ||
          const [
            'riverpod',
            'flutter_riverpod',
            'riverpod_annotation',
            'provider',
          ].any((package) => uri.startsWith('package:$package/'));
      if (businessPackage ||
          (appDependency && !pureAppDependency) ||
          const {'dart:io', 'dart:ffi', 'dart:isolate'}.contains(uri)) {
        report(
          literal.offset,
          'UI-02',
          isSharedWorkspace
              ? 'Conversation workspace UI must not depend on business or platform owners: $uri'
              : 'ACP presentation/preview must not depend on business or platform owners: $uri',
        );
      }
    }
    if (isAcpState &&
        (uri.startsWith('package:flutter/') ||
            uri.startsWith('package:material_ui/') ||
            uri.startsWith('package:cupertino_ui/') ||
            resolved.startsWith('code/anywork/lib/src/l10n/') ||
            resolved.startsWith('code/anywork/lib/src/app/theme/') ||
            resolved.startsWith('code/anywork/lib/src/shared/') ||
            (resolved.startsWith(_acpRoot) &&
                !resolved.startsWith('${_acpRoot}state/')))) {
      report(
        literal.offset,
        'UI-02',
        'ACP presentation values cannot depend on Widgets or UI controllers: $uri',
      );
    }
    if (isAcpViewModel &&
        ((uri.startsWith('package:flutter/') &&
                uri != 'package:flutter/foundation.dart') ||
            uri.startsWith('package:material_ui/') ||
            uri.startsWith('package:cupertino_ui/') ||
            uri.startsWith('package:flutter_riverpod/') ||
            resolved == '${_acpRoot}acp_views.dart' ||
            const [
              'views/',
              'widgets/',
              'connectors/',
              'previews/',
            ].any((directory) => resolved.startsWith('$_acpRoot$directory')) ||
            resolved.startsWith('code/anywork/lib/src/app/') ||
            resolved.startsWith('code/anywork/lib/src/platform/') ||
            const {'dart:io', 'dart:ffi'}.contains(uri))) {
      report(
        literal.offset,
        'UI-02',
        'ACP ViewModel uses domain APIs and injected providers, not Widgets or platform adapters: $uri',
      );
    }
  }

  @override
  void visitNamedType(NamedType node) {
    if ((isAccountState || isAcpState) &&
        const {
          'Future',
          'FutureOr',
          'Stream',
          'StreamSubscription',
          'StreamController',
          'Completer',
          'Timer',
        }.contains(node.name.lexeme)) {
      report(
        node.offset,
        'UI-02',
        'Presentation state values cannot carry asynchronous resources',
      );
    }
    if (isClient &&
        const {'Ref', 'WidgetRef', 'BuildContext'}.contains(node.name.lexeme)) {
      report(
        node.offset,
        'OWN-01',
        'Client cannot depend on ${node.name.lexeme}',
      );
    }
    super.visitNamedType(node);
  }

  @override
  void visitTopLevelVariableDeclaration(TopLevelVariableDeclaration node) {
    _checkSharedVariables(node.variables);
    super.visitTopLevelVariableDeclaration(node);
  }

  @override
  void visitFieldDeclaration(FieldDeclaration node) {
    if (node.isStatic) _checkSharedVariables(node.fields);
    super.visitFieldDeclaration(node);
  }

  void _checkSharedVariables(VariableDeclarationList variables) {
    if (variables.isConst) return;
    final declaredType = variables.type;
    for (final variable in variables.variables) {
      final initializer = variable.initializer;
      if (initializer is TypedLiteral && initializer.isConst ||
          initializer is InstanceCreationExpression && initializer.isConst) {
        continue;
      }
      final typeName = declaredType is NamedType
          ? declaredType.name.lexeme
          : '';
      final constructor = _constructorType(initializer);
      final isMap =
          typeName == 'Map' ||
          const {
            'Map',
            'HashMap',
            'LinkedHashMap',
            'SplayTreeMap',
          }.contains(constructor) ||
          initializer is SetOrMapLiteral &&
              (initializer.typeArguments?.arguments.length == 2 ||
                  initializer.elements.isEmpty ||
                  initializer.elements.any(
                    (element) => element is MapLiteralEntry,
                  ));
      final isBusiness = RegExp(
        r'(client|session|thread|channel|draft|operation|attempt|workspace|lane)',
        caseSensitive: false,
      ).hasMatch('${variable.name.lexeme} $typeName $constructor');
      if (isMap && (isClient || isBusiness)) {
        report(
          variable.offset,
          'LIFE-01',
          'Mutable Client/business maps must belong to an AppGraph instance',
        );
      }
      if (const {
            'StudioClient',
            'AnyworkClient',
            'AppGraph',
          }.contains(typeName) ||
          const {
            'StudioClient',
            'AnyworkClient',
            'AppGraph',
          }.contains(constructor)) {
        report(
          variable.offset,
          'LIFE-01',
          'Construct Client/AppGraph at the app composition root, not as a singleton',
        );
      }
    }
  }

  @override
  void visitClassDeclaration(ClassDeclaration node) {
    _classes.add(node);
    super.visitClassDeclaration(node);
    _classes.removeLast();
  }

  @override
  void visitMethodInvocation(MethodInvocation node) {
    final name = node.methodName.name;
    if (isProvider &&
        (node.target != null || node.isCascaded) &&
        const {
          'session',
          'composer',
          'skills',
          'sessionCosts',
        }.contains(name)) {
      report(
        node.offset,
        'LIFE-03',
        'Provider observation cannot admit a Client owner; observe existing owners created by logical demand',
      );
    }
    if (isCommand &&
        const {'readStudioState', '_reloadProduct'}.contains(name)) {
      report(
        node.offset,
        'CMD-02',
        'Command completion must observe typed owner frames/receipts, not reread aggregate StudioState',
      );
    }
    if (const {'onCancel', 'onResume', 'onDispose'}.contains(name) &&
        node.target?.toSource() == 'ref') {
      for (final argument in node.argumentList.arguments) {
        if (_isOwnedUiScopeDisposal(node, argument)) continue;
        final calls = _LifecycleCalls();
        argument.accept(calls);
        final unsafeCalls = calls.names
            .where(_changesBusinessResource)
            .toList();
        final argumentSource = argument.toSource();
        if (unsafeCalls.isNotEmpty ||
            RegExp(r'clearHistory\s*:\s*true').hasMatch(argumentSource) ||
            (argument is! FunctionExpression &&
                _changesBusinessResource(argumentSource))) {
          report(
            argument.offset,
            'LIFE-02',
            'Provider lifecycle may only detach its observation or close its owned UI scope via the lifecycle helper',
          );
        }
      }
    }
    if (isFeature &&
        _classes.isNotEmpty &&
        const {'watch', 'read'}.contains(name) &&
        node.target?.toSource() == 'ref') {
      final owner = _classes.last;
      final className = owner.namePart.toSource().split(RegExp(r'[<(]')).first;
      final hasBusinessProps = RegExp(
        r'\b(?:required\s+)?this\.(?:threadId|sessionId|model|mode|effort|rows|snapshot|draft)\b',
      ).hasMatch(owner.toSource());
      final watchesBusiness = RegExp(
        r'(?:StoreProvider|CommandsProvider|DraftProvider|threadSessionStoreProvider|studioClientProvider)',
      ).hasMatch(node.argumentList.toSource());
      if (className.endsWith('View') && hasBusinessProps && watchesBusiness) {
        report(
          node.offset,
          'UI-01',
          'View with business props must not read a second business provider; move observation into a Connector',
        );
      }
    }
    super.visitMethodInvocation(node);
  }

  @override
  void visitInstanceCreationExpression(InstanceCreationExpression node) {
    if (isFeature) {
      final type = node.constructorName.type.name.lexeme;
      if (type == 'UniqueKey' ||
          (const {'ValueKey', 'ObjectKey'}.contains(type) &&
              RegExp(
                r'(?:\bDateTime|\bRandom|\.text\b|\.content\b|hashCode|\.toString\()',
              ).hasMatch(node.argumentList.toSource()))) {
        report(
          node.offset,
          'UI-01',
          'Use stable domain identity for keys, not random/time/content values',
        );
      }
    }
    super.visitInstanceCreationExpression(node);
  }

  @override
  void visitCatchClause(CatchClause node) {
    if (node.body.statements.isEmpty) {
      final body = source.substring(node.body.offset, node.body.end);
      if (!body.contains('//') && !body.contains('/*')) {
        report(
          node.offset,
          'ERR-01',
          'Empty catch must explain why dropping this failure is safe',
        );
      }
    }
    super.visitCatchClause(node);
  }
}

String? _constructorType(Expression? expression) => switch (expression) {
  InstanceCreationExpression() => expression.constructorName.type.name.lexeme,
  MethodInvocation() when expression.target == null =>
    expression.methodName.name,
  _ => null,
};

bool _changesBusinessResource(String name) =>
    // Flutter's listener removal detaches an observation, not its resource.
    !RegExp(r'(?:^|\.)removeListener$').hasMatch(name) &&
    RegExp(
      r'(?:close|dispose|clear|reset|delete|remove|releaseOrphans|releaseNewThreadOrphans|releaseAll|setDemand|openChatWindow|attachThread)',
      caseSensitive: false,
    ).hasMatch(name);

final class _LifecycleCalls extends RecursiveAstVisitor<void> {
  final names = <String>[];

  @override
  void visitMethodInvocation(MethodInvocation node) {
    names.add(node.methodName.name);
    super.visitMethodInvocation(node);
  }
}

typedef _UriReport = void Function(int offset, String uri);

final class _UiImportVisitor extends RecursiveAstVisitor<void> {
  _UiImportVisitor({required this.onUri, required this.onPartOf});

  final _UriReport onUri;
  final void Function(int offset, String? uri) onPartOf;

  @override
  void visitImportDirective(ImportDirective node) {
    _emit(node.uri);
    for (final configuration in node.configurations) {
      _emit(configuration.uri);
    }
    super.visitImportDirective(node);
  }

  @override
  void visitExportDirective(ExportDirective node) {
    _emit(node.uri);
    for (final configuration in node.configurations) {
      _emit(configuration.uri);
    }
    super.visitExportDirective(node);
  }

  @override
  void visitPartDirective(PartDirective node) {
    _emit(node.uri);
    super.visitPartDirective(node);
  }

  @override
  void visitPartOfDirective(PartOfDirective node) {
    onPartOf(node.offset, node.uri?.stringValue);
    super.visitPartOfDirective(node);
  }

  void _emit(StringLiteral literal) {
    final uri = literal.stringValue;
    if (uri != null) onUri(literal.offset, uri);
  }
}
