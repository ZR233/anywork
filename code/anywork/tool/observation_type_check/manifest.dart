/// Manifest contract for the generation-time observation type check.
///
/// The manifest is the only input the Rust declaration IR / generator has to
/// provide: an ordered list of observation exports, each with the Dart type
/// expression the generator already emits and the imports that expression
/// needs. Nothing here parses Dart; the expression is copied verbatim into a
/// temporary wrapper library.
library;

/// A structural problem found before any analysis runs.
final class ManifestProblem {
  const ManifestProblem(this.code, this.message, {this.exportId, this.owner});

  final String code;
  final String message;

  /// Set when the problem can be attributed to one manifest entry.
  final String? exportId;
  final OwnerRef? owner;

  Map<String, Object?> toJson() => {
    'code': code,
    'message': message,
    if (exportId != null) 'exportId': exportId,
    if (owner != null) 'owner': owner!.toJson(),
  };

  @override
  String toString() => '$code: $message';
}

/// Where the declaration lives in the Rust source that produced the export.
final class OwnerRef {
  const OwnerRef({
    required this.file,
    required this.line,
    required this.column,
  });

  final String file;
  final int line;
  final int column;

  Map<String, Object?> toJson() => {
    'file': file,
    'line': line,
    'column': column,
  };
}

/// One import the type expression needs, copied verbatim into the wrapper.
final class ImportRef {
  const ImportRef({required this.uri, this.prefix});

  final String uri;
  final String? prefix;

  String toDirective() =>
      prefix == null ? "import '$uri';" : "import '$uri' as $prefix;";

  Map<String, Object?> toJson() => {
    'uri': uri,
    if (prefix != null) 'prefix': prefix,
  };
}

/// The Dart side of one export.
final class TypeRef {
  const TypeRef({required this.typeExpression, required this.imports});

  final String typeExpression;
  final List<ImportRef> imports;
}

/// One ordered manifest entry.
final class ManifestEntry {
  const ManifestEntry({
    required this.exportId,
    required this.owner,
    required this.typeRef,
  });

  final String exportId;
  final OwnerRef owner;
  final TypeRef typeRef;
}

/// Thrown when the manifest itself is not usable; no analysis happens then.
final class ManifestException implements Exception {
  ManifestException(this.problems);

  final List<ManifestProblem> problems;

  @override
  String toString() => 'invalid manifest: ${problems.join('; ')}';
}

/// The validated manifest.
final class Manifest {
  const Manifest(this.entries);

  final List<ManifestEntry> entries;

  /// Parses `version: 1` manifests. Unknown keys are rejected so that IR drift
  /// cannot silently change the meaning of a field.
  static Manifest parse(Object? json) {
    final problems = <ManifestProblem>[];
    final root = _object(json, r'$', problems, const {'version', 'entries'});
    if (root == null) {
      throw ManifestException(problems);
    }
    final version = root['version'];
    if (version != 1) {
      problems.add(
        ManifestProblem('version', 'manifest version must be 1, got $version'),
      );
    }
    final entriesJson = root['entries'];
    final entries = <ManifestEntry>[];
    if (entriesJson is! List<Object?>) {
      problems.add(
        const ManifestProblem('entries', 'entries must be an array'),
      );
    } else {
      final seenIds = <String>{};
      for (var index = 0; index < entriesJson.length; index++) {
        final path =
            r'$.entries['
            '$index'
            ']';
        final entryJson = _object(entriesJson[index], path, problems, const {
          'exportId',
          'owner',
          'dart',
        });
        if (entryJson == null) {
          continue;
        }
        final exportId = _nonEmptyString(
          entryJson['exportId'],
          '$path.exportId',
          problems,
        );
        if (exportId != null && !seenIds.add(exportId)) {
          problems.add(
            ManifestProblem(
              'exportIdDuplicate',
              '$path.exportId duplicates "$exportId"',
            ),
          );
        }
        final owner = _owner(entryJson['owner'], '$path.owner', problems);
        final typeRef = _typeRef(
          entryJson['dart'],
          '$path.dart',
          problems,
          exportId: exportId,
          owner: owner,
        );
        if (exportId == null || owner == null || typeRef == null) {
          continue;
        }
        entries.add(
          ManifestEntry(exportId: exportId, owner: owner, typeRef: typeRef),
        );
      }
    }
    if (problems.isNotEmpty) {
      throw ManifestException(problems);
    }
    return Manifest(entries);
  }

  static Map<String, Object?>? _object(
    Object? value,
    String path,
    List<ManifestProblem> problems,
    Set<String> allowed,
  ) {
    if (value is! Map<String, Object?>) {
      problems.add(ManifestProblem('shape', '$path must be an object'));
      return null;
    }
    for (final key in value.keys) {
      if (!allowed.contains(key)) {
        problems.add(
          ManifestProblem('unknownKey', '$path.$key is not part of version 1'),
        );
      }
    }
    return value;
  }

  static OwnerRef? _owner(
    Object? value,
    String path,
    List<ManifestProblem> problems,
  ) {
    final object = _object(value, path, problems, const {
      'file',
      'line',
      'column',
    });
    if (object == null) {
      return null;
    }
    final file = _nonEmptyString(object['file'], '$path.file', problems);
    final line = _positiveInt(object['line'], '$path.line', problems);
    final column = _positiveInt(object['column'], '$path.column', problems);
    if (file == null || line == null || column == null) {
      return null;
    }
    return OwnerRef(file: file, line: line, column: column);
  }

  static TypeRef? _typeRef(
    Object? value,
    String path,
    List<ManifestProblem> problems, {
    String? exportId,
    OwnerRef? owner,
  }) {
    final object = _object(value, path, problems, const {
      'typeExpression',
      'imports',
    });
    if (object == null) {
      return null;
    }
    final expression = _nonEmptyString(
      object['typeExpression'],
      '$path.typeExpression',
      problems,
    );
    final importsJson = object['imports'];
    final imports = <ImportRef>[];
    if (importsJson is! List<Object?>) {
      problems.add(ManifestProblem('shape', '$path.imports must be an array'));
    } else {
      final prefixes = <String>{};
      for (var index = 0; index < importsJson.length; index++) {
        final importPath = '$path.imports[$index]';
        final importJson = _object(
          importsJson[index],
          importPath,
          problems,
          const {'uri', 'prefix'},
        );
        if (importJson == null) {
          continue;
        }
        final uri = _nonEmptyString(
          importJson['uri'],
          '$importPath.uri',
          problems,
        );
        final prefixRaw = importJson['prefix'];
        String? prefix;
        if (prefixRaw != null) {
          if (prefixRaw is! String || !isImportPrefix(prefixRaw)) {
            problems.add(
              ManifestProblem(
                'prefix',
                '$importPath.prefix must be a Dart identifier',
              ),
            );
          } else {
            prefix = prefixRaw;
            if (!prefixes.add(prefix)) {
              problems.add(
                ManifestProblem(
                  'prefixDuplicate',
                  '$importPath.prefix "$prefix" is used twice in one entry',
                ),
              );
            }
          }
        }
        if (uri != null) {
          _checkExternalImportUri(
            uri,
            '$importPath.uri',
            problems,
            exportId: exportId,
            owner: owner,
          );
          imports.add(ImportRef(uri: uri, prefix: prefix));
        }
      }
    }
    if (expression == null) {
      return null;
    }
    return TypeRef(typeExpression: expression, imports: imports);
  }

  /// Manifest imports are external libraries the generated bindings will use.
  /// Only canonical `package:` / `dart:` URIs are accepted: the verified runtime
  /// hazard is that a wrapper resolves a relative path into another library root
  /// and the VM then loads the same type twice (`==` in the analyzer, distinct
  /// `Type` at runtime). The Rust IR/generator owns the canonical URI; it must
  /// never be inferred from a type name here.
  static void _checkExternalImportUri(
    String uri,
    String path,
    List<ManifestProblem> problems, {
    String? exportId,
    OwnerRef? owner,
  }) {
    final attribution = exportId == null || owner == null
        ? ''
        : ' (export "$exportId" at '
              '${owner.file}:${owner.line}:${owner.column})';
    void reject(String code, String reason) {
      problems.add(
        ManifestProblem(
          code,
          '$path: import "$uri" $reason$attribution',
          exportId: exportId,
          owner: owner,
        ),
      );
    }

    final problem = importUriProblem(uri);
    if (problem != null) reject(problem.code, problem.message);
  }

  /// The single URI syntax policy for manifests and generated-file ownership.
  /// Uri normalizes dot segments and escapes: accepting its normalized result
  /// without comparing the original spelling would hide traversal in old files.
  /// No resolution is performed; removed libraries remain acceptable by syntax.
  static ManifestProblem? importUriProblem(String uri, {bool sdkOnly = false}) {
    ManifestProblem malformed(String message) =>
        ManifestProblem('externalImportMalformed', message);
    final parsed = Uri.tryParse(uri);
    if (parsed == null) return malformed('is not a valid URI');
    if (parsed.scheme.isEmpty) {
      return const ManifestProblem(
        'externalImportRelative',
        'is relative; generated bindings must use a canonical package: or dart: URI',
      );
    }
    if (parsed.scheme != 'package' && parsed.scheme != 'dart') {
      return ManifestProblem(
        'externalImportScheme',
        'uses the "${parsed.scheme}:" scheme; only package: and dart: are canonical',
      );
    }
    // Supported library paths are plain ASCII segments. Encoded characters
    // (including encoded dot/slash/backslash and nested encodings), URI
    // authority/query/fragment and normalized alternate spellings fail closed.
    if (parsed.toString() != uri ||
        parsed.hasAuthority ||
        parsed.hasQuery ||
        parsed.hasFragment ||
        parsed.path.startsWith('/') ||
        parsed.path.contains('%')) {
      return malformed('is not a canonical library URI');
    }
    final segments = parsed.pathSegments;
    if (segments.isEmpty ||
        segments.any(
          (segment) =>
              segment.isEmpty ||
              segment == '.' ||
              segment == '..' ||
              !RegExp(r'^[A-Za-z0-9_.\-]+$').hasMatch(segment),
        )) {
      return malformed(
        'contains an empty or noncanonical library path segment',
      );
    }
    if (parsed.scheme == 'dart') {
      if (segments.length != 1 ||
          !RegExp(r'^[a-z_][a-z0-9_]*$').hasMatch(segments.single)) {
        return malformed('is not a canonical dart: library name');
      }
    } else {
      if (segments.length < 2) {
        return malformed('is not a canonical package: URI');
      }
      if (sdkOnly && segments.first != 'anywork_client') {
        return const ManifestProblem(
          'externalImportSdkBoundary',
          'is outside package:anywork_client/',
        );
      }
    }
    return null;
  }

  static String? _nonEmptyString(
    Object? value,
    String path,
    List<ManifestProblem> problems,
  ) {
    if (value is! String || value.trim().isEmpty) {
      problems.add(
        ManifestProblem('shape', '$path must be a non-empty string'),
      );
      return null;
    }
    return value;
  }

  static int? _positiveInt(
    Object? value,
    String path,
    List<ManifestProblem> problems,
  ) {
    if (value is! int || value < 1) {
      problems.add(
        ManifestProblem('shape', '$path must be a positive integer'),
      );
      return null;
    }
    return value;
  }

  static bool isImportPrefix(String value) =>
      value != '_' && _identifier.hasMatch(value) && !_reserved.contains(value);

  static final RegExp _identifier = RegExp(r'^[A-Za-z_$][A-Za-z0-9_$]*$');

  /// True reserved words only. Built-in/contextual identifiers (`async`,
  /// `await`, `get`, `export`, ...) are legal import prefixes; anything that is
  /// still invalid surfaces as an analyzer error and fails the pass closed.
  static const Set<String> _reserved = {
    'assert',
    'break',
    'case',
    'catch',
    'class',
    'const',
    'continue',
    'default',
    'do',
    'else',
    'enum',
    'extends',
    'false',
    'final',
    'finally',
    'for',
    'if',
    'in',
    'is',
    'new',
    'null',
    'rethrow',
    'return',
    'super',
    'switch',
    'this',
    'throw',
    'true',
    'try',
    'var',
    'void',
    'while',
    'with',
  };
}
