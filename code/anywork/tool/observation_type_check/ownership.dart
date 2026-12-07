/// Syntax-only ownership proof for old bindings, including deleted SDK types.
/// Static text comes from the Rust emitter, never from the file being claimed.
library;

import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';

import 'manifest.dart';

final class OwnershipFailure implements Exception {
  const OwnershipFailure(this.message, this.offset);
  final String message;
  final int offset;
}

/// Full-unit parse, whitelisted dynamic AST, safe re-emission and byte equality.
/// This deliberately does not resolve the old file or compare it to a manifest.
Map<String, Object?> checkOwnership({
  required String source,
  required String path,
  required Map<String, Object?> canonical,
}) {
  final parsed = parseString(content: source, throwIfDiagnostics: false);
  Never refuse(String message, [int offset = 0]) =>
      throw OwnershipFailure(message, offset);
  String block(String name) {
    final value = canonical[name];
    if (value is! String) refuse('missing emitter block: $name');
    return value;
  }

  String slice(AstNode node) => source.substring(node.offset, node.end);
  try {
    final provenance = block('provenance');
    if (!source.startsWith(provenance)) refuse('provenance does not match');
    if (parsed.errors.isNotEmpty) {
      final error = parsed.errors.first;
      refuse(error.message, error.offset);
    }
    final unit = parsed.unit;
    if (unit.declarations.length != 3 ||
        unit.declarations[0] is! ClassDeclaration ||
        unit.declarations[1] is! TopLevelVariableDeclaration ||
        unit.declarations[2] is! FunctionDeclaration) {
      refuse(
        'expected only the generated class, table and lookup function',
        unit.declarations.isEmpty ? 0 : unit.declarations.last.offset,
      );
    }
    // Even the known empty unit has been parsed and checked in full.
    if (source == block('emptyFile')) return {'owned': true};

    final imports = <String>[];
    final prefixes = <String>{};
    // Passed by the emitter, not inferred from the source being claimed.
    final reservedNames = canonical['reservedImportPrefixes'];
    if (reservedNames is! List<Object?> ||
        reservedNames.isEmpty ||
        reservedNames.any((name) => name is! String)) {
      refuse('missing emitter reserved import prefixes');
    }
    for (final directive in unit.directives) {
      if (directive is! ImportDirective) {
        refuse('only generated imports are allowed', directive.offset);
      }
      final uri = directive.uri.stringValue;
      final prefix = directive.prefix?.name;
      if (uri == null ||
          prefix == null ||
          Manifest.importUriProblem(uri, sdkOnly: true) != null ||
          !Manifest.isImportPrefix(prefix) ||
          reservedNames.contains(prefix) ||
          !prefixes.add(prefix)) {
        refuse('unsafe or duplicate import', directive.offset);
      }
      final line = "import '$uri' as $prefix;";
      // Includes metadata, conditional imports, combinators and deferred.
      if (slice(directive) != line) {
        refuse('import is not emitter canonical text', directive.offset);
      }
      imports.add(line);
    }
    if (imports.isEmpty ||
        imports.join('\n') != (imports.toList()..sort()).join('\n')) {
      refuse('imports must be nonempty and in emitter order');
    }
    final table = unit.declarations[1] as TopLevelVariableDeclaration;
    final variables = table.variables.variables;
    if (variables.length != 1)
      refuse('table must declare one variable', table.offset);
    final initializer = variables.single.initializer;
    if (initializer is! ListLiteral)
      refuse('table must be a list', table.offset);

    final rows = <String>[];
    String? previousId;
    for (final element in initializer.elements) {
      // A parser without resolution can represent an implicit constructor call
      // as MethodInvocation. NamedType is a TypeAnnotation, never an argument.
      final ArgumentList arguments;
      if (element is InstanceCreationExpression) {
        arguments = element.argumentList;
      } else if (element is MethodInvocation) {
        arguments = element.argumentList;
      } else {
        refuse('row must be a binding constructor call', element.offset);
      }
      if (arguments.arguments.length != 2) {
        refuse('row needs exactly two arguments', element.offset);
      }
      final idNode = arguments.arguments[0];
      final typeNode = arguments.arguments[1];
      if (idNode is! SimpleStringLiteral) {
        refuse('export id must be a plain literal', idNode.offset);
      }
      final id = idNode.value;
      if (!RegExp(r'^[a-z0-9_.\-]+$').hasMatch(id) ||
          (previousId != null && previousId.compareTo(id) >= 0)) {
        refuse('unsafe, duplicate or unordered export id', idNode.offset);
      }
      previousId = id;
      final expression = slice(typeNode);
      final typeProblem = nominalTypeProblem(expression);
      if (typeProblem != null) refuse(typeProblem, typeNode.offset);
      final row = "ObservationTypeBinding('$id', $expression)";
      // This rejects new/const/named constructors, other callees and injected
      // arguments without depending on resolution or toSource normalization.
      if (slice(element) != row) {
        refuse('row is not emitter canonical text', element.offset);
      }
      rows.add('  $row,\n');
    }
    if (rows.isEmpty)
      refuse('only the exact empty template owns an empty table');
    final rebuilt =
        '$provenance${imports.join('\n')}\n'
        '${block('headAfterImports')}${rows.join()}${block('tailAfterRows')}';
    if (rebuilt != source) {
      var at = 0;
      while (at < source.length &&
          at < rebuilt.length &&
          source.codeUnitAt(at) == rebuilt.codeUnitAt(at)) {
        at++;
      }
      refuse(
        'unconsumed or noncanonical content differs from emitter bytes',
        at,
      );
    }
    return {'owned': true};
  } on OwnershipFailure catch (error) {
    final location = parsed.lineInfo.getLocation(error.offset);
    return {
      'owned': false,
      'path': path,
      'offset': error.offset,
      'line': location.lineNumber,
      'column': location.columnNumber,
      'message': error.message,
    };
  }
}

/// Uses only the official parser's type grammar; not a type identity oracle.
/// Nominal syntax is checked in a type position because unresolved expression
/// ASTs may be identifiers, type literals or generic function references.
String? nominalTypeProblem(String expression) {
  const prefix = 'typedef OwnershipType = ';
  final parsed = parseString(
    content: '$prefix$expression;',
    throwIfDiagnostics: false,
  );
  if (parsed.errors.isNotEmpty) return 'invalid nominal type syntax';
  final unit = parsed.unit;
  if (unit.directives.isNotEmpty || unit.declarations.length != 1) {
    return 'type contains extra declarations or directives';
  }
  final alias = unit.declarations.single;
  if (alias is! GenericTypeAlias) return 'type is not a nominal alias';
  final type = alias.type;
  if (type.offset != prefix.length ||
      type.end != prefix.length + expression.length) {
    return 'type has unconsumed content';
  }
  bool closed(TypeAnnotation node) =>
      node is NamedType &&
      node.question == null &&
      !const {'dynamic', 'void', 'Never'}.contains(node.name.lexeme) &&
      (node.typeArguments?.arguments.every(closed) ?? true);
  if (!closed(type)) return 'type must be closed, nonnullable nominal syntax';
  // Byte-rebuilding a raw type slice must never echo an arbitrary comment.
  for (var token = parsed.unit.beginToken; !token.isEof; token = token.next!) {
    if (token.precedingComments != null)
      return 'comments are not allowed in a type';
  }
  return null;
}
