/// Generation-time check for Issue #802 observation types.
///
/// One validation pass = one `AnalysisContextCollection` over the real
/// `code/anywork_client` package context + one `AnalysisSession`. Every manifest
/// entry becomes its own wrapper library (preserving its imports); one aggregate
/// library imports all wrappers with unique prefixes and declares
/// `ReturnType checkN() => throw ...;`. The resolved `DartType` of each
/// `returnType` is compared pairwise with `==` inside that single session.
///
/// Uniqueness is decided by `DartType.operator==` only. No display string, no
/// `toString`, no `isSubtypeOf`, and no custom type canonicalizer is used.
library;

import 'dart:convert';
import 'dart:io';

import 'package:analyzer/dart/analysis/analysis_context_collection.dart';
import 'package:analyzer/dart/analysis/results.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/element/type.dart';
import 'package:analyzer/diagnostic/diagnostic.dart';
import 'package:analyzer/file_system/overlay_file_system.dart';
import 'package:analyzer/file_system/physical_file_system.dart';

import 'manifest.dart';
import 'type_rules.dart';

/// Outcome of one validation pass.
enum ValidationStatus {
  /// Every entry resolved, was accepted, and no two entries share a type.
  ok,

  /// The manifest itself is unusable; no analysis ran.
  invalidManifest,

  /// The analysis session was not trustworthy (related unit errors, unresolved
  /// aggregate, missing resolved return type). No per-entry verdict is claimed.
  analysisFailed,

  /// At least one entry is not an acceptable public observation type.
  rejected,

  /// Two or more accepted entries resolve to the same Dart type.
  conflicts,
}

/// One analyzer diagnostic that made the pass fail closed.
final class AnalysisDiagnostic {
  const AnalysisDiagnostic({
    required this.path,
    required this.severity,
    required this.code,
    required this.offset,
    required this.message,
  });

  final String path;
  final String severity;
  final String code;
  final int offset;
  final String message;

  Map<String, Object?> toJson() => {
    'path': path,
    'severity': severity,
    'code': code,
    'offset': offset,
    'message': message,
  };
}

/// Verdict for one manifest entry.
final class EntryResult {
  const EntryResult({
    required this.exportId,
    required this.owner,
    required this.checkName,
    required this.accepted,
    this.reason,
    this.detail,
    this.displayString,
  });

  final String exportId;
  final OwnerRef owner;
  final String checkName;
  final bool accepted;
  final String? reason;
  final String? detail;
  final String? displayString;

  Map<String, Object?> toJson() => {
    'exportId': exportId,
    'owner': owner.toJson(),
    'checkName': checkName,
    'accepted': accepted,
    if (reason != null) 'reason': reason,
    if (detail != null) 'detail': detail,
    if (displayString != null) 'displayString': displayString,
  };
}

/// Two accepted entries that resolve to the same Dart type.
final class ConflictResult {
  const ConflictResult({
    required this.first,
    required this.second,
    required this.displayString,
  });

  final EntryResult first;
  final EntryResult second;
  final String displayString;

  Map<String, Object?> toJson() => {
    'firstExportId': first.exportId,
    'firstOwner': first.owner.toJson(),
    'secondExportId': second.exportId,
    'secondOwner': second.owner.toJson(),
    'displayString': displayString,
  };
}

/// Full report; also the JSON contract handed back to the generator.
final class ValidationReport {
  const ValidationReport({
    required this.status,
    this.entries = const [],
    this.conflicts = const [],
    this.diagnostics = const [],
    this.problems = const [],
    this.workspaceDir,
    this.sessionId,
    this.finalUnit,
  });

  final ValidationStatus status;
  final List<EntryResult> entries;
  final List<ConflictResult> conflicts;
  final List<AnalysisDiagnostic> diagnostics;
  final List<ManifestProblem> problems;
  final String? workspaceDir;
  final int? sessionId;
  final Map<String, Object?>? finalUnit;

  bool get isOk => status == ValidationStatus.ok;

  Map<String, Object?> toJson() => {
    'status': status.name,
    if (workspaceDir != null) 'workspaceDir': workspaceDir,
    if (sessionId != null) 'sessionId': sessionId,
    if (finalUnit != null) 'finalUnit': finalUnit,
    'entries': [for (final entry in entries) entry.toJson()],
    'conflicts': [for (final conflict in conflicts) conflict.toJson()],
    'diagnostics': [for (final diagnostic in diagnostics) diagnostic.toJson()],
    'problems': [for (final problem in problems) problem.toJson()],
    'summary': {
      'entries': entries.length,
      'accepted': entries.where((entry) => entry.accepted).length,
      'rejected': entries.where((entry) => !entry.accepted).length,
      'conflicts': conflicts.length,
      'diagnostics': diagnostics.length,
      'problems': problems.length,
    },
  };
}

/// Runs one validation pass.
///
/// [manifestJson] is the decoded manifest value, [clientRoot] the real
/// `code/anywork_client` package root, and [workspaceDir] the directory under
/// that package where wrapper/aggregate libraries are written (it must stay
/// inside the client package so the analyzer puts it in that package context).
Future<ValidationReport> validateObservationTypes({
  required Object? manifestJson,
  required String clientRoot,
  required String workspaceDir,
  String? sdkPath,
  bool keepWorkspace = false,
  String? verifySource,
  String? verifyPath,
}) async {
  final Manifest manifest;
  try {
    manifest = Manifest.parse(manifestJson);
  } on ManifestException catch (error) {
    return ValidationReport(
      status: ValidationStatus.invalidManifest,
      problems: error.problems,
      workspaceDir: workspaceDir,
    );
  }

  final passDir = Directory('$workspaceDir/pass');
  final aggregatePath = '${passDir.path}/aggregate.dart';
  final sdk = sdkPath ?? _dartSdkPath();
  AnalysisContextCollection? collection;
  try {
    _resetDirectory(passDir);
    final wrapperPaths = <String>[];
    for (var index = 0; index < manifest.entries.length; index++) {
      final path = '${passDir.path}/wrapper_$index.dart';
      File(path)
          .writeAsStringSync(_wrapperSource(manifest.entries[index], index));
      wrapperPaths.add(path);
    }
    File(aggregatePath)
        .writeAsStringSync(_aggregateSource(manifest.entries.length));

    final overlay = OverlayResourceProvider(PhysicalResourceProvider.INSTANCE);
    // Overlay the real output URI before the only AnalysisSession is created.
    // Never stage a candidate on top of the existing generated file.
    if (verifySource != null) {
      if (verifyPath == null) {
        throw ArgumentError('verifyPath is required with verifySource');
      }
      overlay.setOverlay(
        verifyPath,
        content: verifySource,
        modificationStamp: 1,
      );
    }
    collection = AnalysisContextCollection(
      includedPaths: [clientRoot],
      sdkPath: sdk,
      resourceProvider: overlay,
    );
    // One session for the whole pass; every library below is resolved through it.
    final session = collection.contextFor(aggregatePath).currentSession;
    final sessionId = identityHashCode(session);

    final aggregateLibrary = await session.getResolvedLibrary(aggregatePath);
    if (aggregateLibrary is! ResolvedLibraryResult) {
      return _analysisFailure(
        ValidationStatus.analysisFailed,
        workspaceDir,
        sessionId,
        AnalysisDiagnostic(
          path: aggregatePath,
          severity: 'error',
          code: 'aggregateNotResolved',
          offset: 0,
          message:
              'aggregate library did not resolve: ${aggregateLibrary.runtimeType}',
        ),
      );
    }

    final diagnostics = <AnalysisDiagnostic>[];
    for (final unit in aggregateLibrary.units) {
      diagnostics.addAll(_errorDiagnostics(unit));
    }
    for (final path in wrapperPaths) {
      final wrapper = await session.getResolvedLibrary(path);
      if (wrapper is! ResolvedLibraryResult) {
        diagnostics.add(
          AnalysisDiagnostic(
            path: path,
            severity: 'error',
            code: 'wrapperNotResolved',
            offset: 0,
            message: 'wrapper library did not resolve: ${wrapper.runtimeType}',
          ),
        );
        continue;
      }
      for (final unit in wrapper.units) {
        diagnostics.addAll(_errorDiagnostics(unit));
      }
    }
    if (diagnostics.isNotEmpty) {
      return ValidationReport(
        status: ValidationStatus.analysisFailed,
        diagnostics: diagnostics,
        workspaceDir: workspaceDir,
        sessionId: sessionId,
      );
    }

    final aggregateUnit = aggregateLibrary.unitWithPath(aggregatePath);
    if (aggregateUnit == null) {
      return _analysisFailure(
        ValidationStatus.analysisFailed,
        workspaceDir,
        sessionId,
        AnalysisDiagnostic(
          path: aggregatePath,
          severity: 'error',
          code: 'aggregateUnitMissing',
          offset: 0,
          message: 'aggregate library has no unit for its own path',
        ),
      );
    }

    final resolved = <String, DartType>{};
    for (final declaration in aggregateUnit.unit.declarations) {
      if (declaration is! FunctionDeclaration) {
        continue;
      }
      final type = declaration.returnType?.type;
      if (type != null) {
        resolved[declaration.name.lexeme] = type;
      }
    }

    final entries = <EntryResult>[];
    final types = <DartType>[];
    var sawRejected = false;
    for (var index = 0; index < manifest.entries.length; index++) {
      final entry = manifest.entries[index];
      final checkName = 'check$index';
      final type = resolved[checkName];
      if (type == null) {
        return _analysisFailure(
          ValidationStatus.analysisFailed,
          workspaceDir,
          sessionId,
          AnalysisDiagnostic(
            path: aggregatePath,
            severity: 'error',
            code: 'missingReturnType',
            offset: 0,
            message: '$checkName has no resolved return type',
          ),
        );
      }
      if (type is InvalidType) {
        return _analysisFailure(
          ValidationStatus.analysisFailed,
          workspaceDir,
          sessionId,
          AnalysisDiagnostic(
            path: aggregatePath,
            severity: 'error',
            code: 'invalidType',
            offset: 0,
            message:
                '$checkName resolved to InvalidType for "${entry.exportId}"',
          ),
        );
      }
      final verdict = classifyPublicType(type);
      sawRejected = sawRejected || !verdict.isAccepted;
      entries.add(
        EntryResult(
          exportId: entry.exportId,
          owner: entry.owner,
          checkName: checkName,
          accepted: verdict.isAccepted,
          reason: verdict.reason,
          detail: verdict.detail,
          displayString: type.getDisplayString(),
        ),
      );
      types.add(type);
    }

    final conflicts = <ConflictResult>[];
    for (var first = 0; first < entries.length; first++) {
      if (!entries[first].accepted) {
        continue;
      }
      for (var second = first + 1; second < entries.length; second++) {
        if (!entries[second].accepted) {
          continue;
        }
        // The only uniqueness oracle: the analyzer's public `==` inside this
        // one session. Order follows the manifest order of the entries.
        if (types[first] == types[second]) {
          conflicts.add(
            ConflictResult(
              first: entries[first],
              second: entries[second],
              displayString: types[first].getDisplayString(),
            ),
          );
        }
      }
    }

    Map<String, Object?>? finalUnit;
    if (verifySource != null && verifyPath != null) {
      final library = await session.getResolvedLibrary(verifyPath);
      final finalDiagnostics = <AnalysisDiagnostic>[];
      if (library is ResolvedLibraryResult) {
        for (final unit in library.units) {
          for (final diagnostic in unit.diagnostics) {
            finalDiagnostics.add(
              AnalysisDiagnostic(
                path: unit.path,
                severity: diagnostic.severity.name,
                code: diagnostic.diagnosticCode.lowerCaseName,
                offset: diagnostic.offset,
                message: diagnostic.message,
              ),
            );
          }
        }
      } else {
        finalDiagnostics.add(
          AnalysisDiagnostic(
            path: verifyPath,
            severity: 'error',
            code: 'finalUnitNotResolved',
            offset: 0,
            message:
                'candidate library did not resolve: ${library.runtimeType}',
          ),
        );
      }
      diagnostics.addAll(finalDiagnostics);
      finalUnit = {
        'path': verifyPath,
        'ok': finalDiagnostics.isEmpty,
        'diagnostics': [for (final d in finalDiagnostics) d.toJson()],
      };
    }
    final ValidationStatus status;
    if (sawRejected) {
      status = ValidationStatus.rejected;
    } else if (conflicts.isNotEmpty) {
      status = ValidationStatus.conflicts;
    } else if (finalUnit?['ok'] == false) {
      status = ValidationStatus.rejected;
    } else {
      status = ValidationStatus.ok;
    }
    return ValidationReport(
      status: status,
      entries: entries,
      conflicts: conflicts,
      workspaceDir: workspaceDir,
      sessionId: sessionId,
      finalUnit: finalUnit,
      diagnostics: diagnostics,
    );
  } finally {
    await collection?.dispose();
    if (!keepWorkspace) {
      _deleteIfExists(passDir);
      _deleteIfEmpty(Directory(workspaceDir));
    }
  }
}

/// Convenience wrapper that decodes JSON text first.
Future<ValidationReport> validateObservationTypesJson({
  required String manifestJson,
  required String clientRoot,
  required String workspaceDir,
  String? sdkPath,
  bool keepWorkspace = false,
  String? verifySource,
  String? verifyPath,
}) async {
  Object? decoded;
  try {
    decoded = const JsonCodec().decode(manifestJson);
  } on FormatException catch (error) {
    return ValidationReport(
      status: ValidationStatus.invalidManifest,
      problems: [
        ManifestProblem('json', 'manifest is not valid JSON: ${error.message}'),
      ],
      workspaceDir: workspaceDir,
    );
  }
  return validateObservationTypes(
    manifestJson: decoded,
    clientRoot: clientRoot,
    workspaceDir: workspaceDir,
    sdkPath: sdkPath,
    keepWorkspace: keepWorkspace,
    verifySource: verifySource,
    verifyPath: verifyPath,
  );
}

ValidationReport _analysisFailure(
  ValidationStatus status,
  String workspaceDir,
  int sessionId,
  AnalysisDiagnostic diagnostic,
) => ValidationReport(
  status: status,
  diagnostics: [diagnostic],
  workspaceDir: workspaceDir,
  sessionId: sessionId,
);

String _wrapperSource(ManifestEntry entry, int index) {
  final buffer = StringBuffer()
    ..writeln('// ignore_for_file: type=lint')
    ..writeln('// Generated by code/anywork/tool/observation_type_check.');
  for (final import in entry.typeRef.imports) {
    buffer.writeln(import.toDirective());
  }
  buffer
    ..writeln()
    ..writeln('typedef ObservedType$index = ${entry.typeRef.typeExpression};');
  return buffer.toString();
}

String _aggregateSource(int count) {
  final buffer = StringBuffer()
    ..writeln('// ignore_for_file: type=lint')
    ..writeln('// Generated by code/anywork/tool/observation_type_check.');
  for (var index = 0; index < count; index++) {
    buffer.writeln("import 'wrapper_$index.dart' as w$index;");
  }
  buffer.writeln();
  for (var index = 0; index < count; index++) {
    buffer.writeln(
      'w$index.ObservedType$index check$index() => '
      "throw UnimplementedError('generated observation type probe');",
    );
  }
  return buffer.toString();
}

List<AnalysisDiagnostic> _errorDiagnostics(ResolvedUnitResult unit) => [
  for (final diagnostic in unit.diagnostics)
    if (diagnostic.severity == Severity.error)
      AnalysisDiagnostic(
        path: unit.path,
        severity: diagnostic.severity.name,
        code: diagnostic.diagnosticCode.lowerCaseName,
        offset: diagnostic.offset,
        message: diagnostic.message,
      ),
];

// Note: the wrapper typedef occupies `DartType.alias` for every entry
// (`ObservedType<i>`), so a source alias name is not observable through this
// pipeline. Identity never depended on it: `DupAliasChain == Dup` is verified by
// the self test.

String _dartSdkPath() => File(Platform.resolvedExecutable).parent.parent.path;

void _resetDirectory(Directory directory) {
  if (directory.existsSync()) {
    directory.deleteSync(recursive: true);
  }
  directory.createSync(recursive: true);
}

void _deleteIfExists(Directory directory) {
  if (directory.existsSync()) {
    directory.deleteSync(recursive: true);
  }
}

void _deleteIfEmpty(Directory directory) {
  if (directory.existsSync() && directory.listSync().isEmpty) {
    directory.deleteSync();
  }
}
