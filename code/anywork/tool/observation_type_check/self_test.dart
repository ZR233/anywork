/// Black-box cases for the generation-time observation type check.
///
/// Run from `code/anywork`: `dart run tool/observation_type_check/self_test.dart`.
/// Exit code 0 means every check passed; failures print with labels.
library;

import 'dart:io';

import 'observation_binding_registry.dart';
import 'observation_type_check.dart';
import 'paths.dart';

/// Local extension type: erases to `int` at runtime.
extension type _LocalMeters(int value) {}

var _checks = 0;
final _failures = <String>[];

void _expect(String label, bool condition, [String detail = '']) {
  _checks++;
  if (!condition) {
    _failures.add(detail.isEmpty ? label : '$label: $detail');
  }
}

Map<String, Object?> _manifest(List<Map<String, Object?>> entries) => {
  'version': 1,
  'entries': entries,
};

Map<String, Object?> _entry(
  String exportId,
  String expression,
  List<Map<String, Object?>> imports, {
  String file = 'src/observe.rs',
  int line = 1,
  int column = 1,
}) => {
  'exportId': exportId,
  'owner': {'file': file, 'line': line, 'column': column},
  'dart': {'typeExpression': expression, 'imports': imports},
};

const List<Map<String, Object?>> _clientImport = [
  {'uri': 'package:anywork_client/anywork_client.dart', 'prefix': 'acp'},
];
const List<Map<String, Object?>> _fixtureImport = [
  {
    'uri': 'package:anywork_client/$_fixtureLibName/fixture_aliases.dart',
    'prefix': 'fx',
  },
];
const List<Map<String, Object?>> _reexportImport = [
  {
    'uri': 'package:anywork_client/$_fixtureLibName/reexport_two.dart',
    'prefix': 'rc',
  },
];
const List<Map<String, Object?>> _dartAsyncImport = [
  {'uri': 'dart:async', 'prefix': 'dartAsync'},
];
const List<Map<String, Object?>> _plainAImport = [
  {
    'uri': 'package:anywork_client/$_fixtureLibName/plain_a.dart',
    'prefix': 'a',
  },
];
const List<Map<String, Object?>> _plainBImport = [
  {
    'uri': 'package:anywork_client/$_fixtureLibName/plain_b.dart',
    'prefix': 'b',
  },
];

/// Fixtures must be reachable through a canonical `package:` URI, so they live
/// under the client package's `lib/` for the duration of this test.
const _fixtureLibName = 'zz_observation_type_check_selftest';

Future<void> main() async {
  final clientRoot = defaultClientRoot();
  final workspaceDir = Directory(
    '$clientRoot/build/observation_type_check_selftest',
  )..createSync(recursive: true);
  final fixtureDir = Directory('$clientRoot/lib/$_fixtureLibName');
  if (fixtureDir.existsSync()) {
    fixtureDir.deleteSync(recursive: true);
  }
  _writeFixtures(fixtureDir);
  final workspace = workspaceDir.path;
  try {
    await _manifestInvalidCases(clientRoot, workspace);
    await _acceptedAndConflictCases(clientRoot, workspace);
    await _rejectionCases(clientRoot, workspace);
    await _analysisFailureCases(clientRoot, workspace);
    await _importPolicyCases(clientRoot, workspace);
    await _runtimeSplitWitnessCase(clientRoot, workspace, fixtureDir.path);
    _registryCases();
    _extensionTypeErasureCase();
  } finally {
    if (workspaceDir.existsSync()) {
      workspaceDir.deleteSync(recursive: true);
    }
    if (fixtureDir.existsSync()) {
      fixtureDir.deleteSync(recursive: true);
    }
  }
  _expect(
    'fixture_libraries_cleaned_up',
    !fixtureDir.existsSync() && !workspaceDir.existsSync(),
    '${fixtureDir.path} / ${workspaceDir.path}',
  );
  stdout.writeln('checks=$_checks failures=${_failures.length}');
  for (final failure in _failures) {
    stdout.writeln('FAILED $failure');
  }
  exitCode = _failures.isEmpty ? 0 : 1;
}

Future<ValidationReport> _run(
  String clientRoot,
  String workspace,
  Object? manifest, {
  bool keepWorkspace = false,
}) => validateObservationTypes(
  manifestJson: manifest,
  clientRoot: clientRoot,
  workspaceDir: workspace,
  keepWorkspace: keepWorkspace,
);

void _writeFixtures(Directory fixtures) {
  fixtures.createSync(recursive: true);
  File('${fixtures.path}/fixture_aliases.dart').writeAsStringSync('''
class Dup {
  const Dup();
}

enum DupKind { only }

typedef DupAlias = Dup;
typedef DupAliasChain = DupAlias;

extension type Meters(int value) {}

class Box<T> {
  const Box();
}
''');
  File('${fixtures.path}/reexport_one.dart')
      .writeAsStringSync("export 'fixture_aliases.dart';\n");
  File('${fixtures.path}/reexport_two.dart')
      .writeAsStringSync("export 'reexport_one.dart';\n");
  File('${fixtures.path}/plain_a.dart')
      .writeAsStringSync('class Dup {\n  const Dup();\n}\n');
  File('${fixtures.path}/plain_b.dart')
      .writeAsStringSync('class Dup {\n  const Dup();\n}\n');
}

Future<void> _manifestInvalidCases(String clientRoot, String workspace) async {
  final versionReport = await _run(clientRoot, workspace, {
    'version': 2,
    'entries': <Object?>[],
  });
  _expect(
    'manifest_version_rejected',
    versionReport.status == ValidationStatus.invalidManifest &&
        versionReport.problems.any((problem) => problem.code == 'version'),
    '${versionReport.status} ${versionReport.problems}',
  );

  final duplicateId = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('same.id', 'int', const []),
      _entry('same.id', 'String', const []),
    ]),
  );
  _expect(
    'manifest_duplicate_export_id_rejected',
    duplicateId.status == ValidationStatus.invalidManifest &&
        duplicateId.problems.any(
          (problem) => problem.code == 'exportIdDuplicate',
        ),
    '${duplicateId.status} ${duplicateId.problems}',
  );

  final missingOwner = await _run(clientRoot, workspace, {
    'version': 1,
    'entries': [
      {
        'exportId': 'no.owner',
        'owner': {'file': 'src/x.rs', 'column': 1},
        'dart': {'typeExpression': 'int', 'imports': <Object?>[]},
      },
    ],
  });
  _expect(
    'manifest_missing_owner_line_rejected',
    missingOwner.status == ValidationStatus.invalidManifest &&
        missingOwner.problems.any((problem) => problem.code == 'shape'),
    '${missingOwner.status} ${missingOwner.problems}',
  );

  final unknownKey = await _run(clientRoot, workspace, {
    'version': 1,
    'entries': <Object?>[],
    'extra': true,
  });
  _expect(
    'manifest_unknown_key_rejected',
    unknownKey.status == ValidationStatus.invalidManifest &&
        unknownKey.problems.any((problem) => problem.code == 'unknownKey'),
    '${unknownKey.status} ${unknownKey.problems}',
  );
}

Future<void> _acceptedAndConflictCases(
  String clientRoot,
  String workspace,
) async {
  final single = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('single.count', 'acp.CanonicalValue<int>', _clientImport),
    ]),
  );
  _expect(
    'single_real_type_accepted',
    single.status == ValidationStatus.ok && single.entries.single.accepted,
    '${single.status} ${single.toJson()['summary']}',
  );

  final realConflict = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry(
        'observation.count',
        'acp.CanonicalValue<int>',
        _clientImport,
        file: 'src/count.rs',
        line: 10,
        column: 3,
      ),
      _entry(
        'observation.ratio',
        'acp.CanonicalValue<int>',
        _clientImport,
        file: 'src/ratio.rs',
        line: 20,
        column: 7,
      ),
    ]),
  );
  _expect(
    'real_type_conflict_detected',
    realConflict.status == ValidationStatus.conflicts &&
        realConflict.conflicts.length == 1,
    '${realConflict.status} conflicts=${realConflict.conflicts.length}',
  );
  final pair = realConflict.conflicts.isEmpty
      ? null
      : realConflict.conflicts.single;
  _expect(
    'real_type_conflict_reports_both_owners',
    pair != null &&
        pair.first.exportId == 'observation.count' &&
        pair.second.exportId == 'observation.ratio' &&
        pair.second.owner.file == 'src/ratio.rs' &&
        pair.second.owner.line == 20 &&
        pair.second.owner.column == 7,
    '${pair?.first.exportId} / ${pair?.second.exportId}',
  );

  final aliasConflict = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('alias.chain', 'fx.DupAliasChain', _fixtureImport),
      _entry('alias.direct', 'fx.Dup', _fixtureImport),
    ]),
  );
  _expect(
    'multi_level_alias_conflicts_with_aliased_type',
    aliasConflict.status == ValidationStatus.conflicts &&
        aliasConflict.conflicts.length == 1 &&
        aliasConflict.conflicts.single.displayString == 'Dup',
    '${aliasConflict.status} ${aliasConflict.conflicts.isEmpty ? null : aliasConflict.conflicts.single.displayString}',
  );
  _expect(
    'wrapper_typedef_owns_the_alias_slot',
    aliasConflict.entries.length == 2 &&
        aliasConflict.entries.every((entry) => entry.accepted),
    '${aliasConflict.entries.map((entry) => entry.accepted).toList()}',
  );

  final reexportConflict = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('reexport.dup', 'rc.Dup', _reexportImport),
      _entry('direct.dup', 'fx.Dup', _fixtureImport),
    ]),
  );
  _expect(
    'cross_library_reexport_conflicts_with_direct_import',
    reexportConflict.status == ValidationStatus.conflicts &&
        reexportConflict.conflicts.length == 1,
    '${reexportConflict.status} conflicts=${reexportConflict.conflicts.length}',
  );

  final sameName = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('plain.a', 'a.Dup', _plainAImport),
      _entry('plain.b', 'b.Dup', _plainBImport),
    ]),
  );
  _expect(
    'same_name_different_library_is_not_a_conflict',
    sameName.status == ValidationStatus.ok && sameName.conflicts.isEmpty,
    '${sameName.status} conflicts=${sameName.conflicts.length}',
  );

  final genericSame = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('generic.first', 'acp.CanonicalValue<String>', _clientImport),
      _entry('generic.second', 'acp.CanonicalValue<String>', _clientImport),
    ]),
  );
  _expect(
    'same_generic_argument_conflicts',
    genericSame.status == ValidationStatus.conflicts,
    '${genericSame.status}',
  );

  final genericDifferent = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('generic.int', 'acp.CanonicalValue<int>', _clientImport),
      _entry('generic.string', 'acp.CanonicalValue<String>', _clientImport),
    ]),
  );
  _expect(
    'different_generic_argument_is_not_a_conflict',
    genericDifferent.status == ValidationStatus.ok &&
        genericDifferent.conflicts.isEmpty,
    '${genericDifferent.status} conflicts=${genericDifferent.conflicts.length}',
  );

  final nested = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('nested.box', 'fx.Box<fx.Dup>', _fixtureImport),
      _entry('nested.box.other', 'fx.Box<fx.DupKind>', _fixtureImport),
    ]),
  );
  _expect(
    'closed_generic_arguments_are_compared',
    nested.status == ValidationStatus.ok && nested.conflicts.isEmpty,
    '${nested.status} conflicts=${nested.conflicts.length}',
  );

  final empty = await _run(clientRoot, workspace, _manifest(const []));
  _expect(
    'empty_manifest_is_ok',
    empty.status == ValidationStatus.ok && empty.entries.isEmpty,
    '${empty.status}',
  );

  _expect(
    'pass_workspace_is_cleaned_up',
    !Directory('$workspace/pass').existsSync(),
    '$workspace/pass still exists',
  );

  final kept = await _run(
    clientRoot,
    workspace,
    _manifest([_entry('kept.count', 'acp.CanonicalValue<int>', _clientImport)]),
    keepWorkspace: true,
  );
  final aggregate = File('$workspace/pass/aggregate.dart');
  final wrapper = File('$workspace/pass/wrapper_0.dart');
  final aggregateSource = aggregate.existsSync()
      ? aggregate.readAsStringSync()
      : '';
  final wrapperSource = wrapper.existsSync() ? wrapper.readAsStringSync() : '';
  _expect(
    'kept_workspace_contains_generated_sources',
    kept.status == ValidationStatus.ok &&
        aggregateSource.contains("import 'wrapper_0.dart' as w0;") &&
        aggregateSource.contains('w0.ObservedType0 check0() =>') &&
        wrapperSource.contains(
          "import 'package:anywork_client/anywork_client.dart' as acp;",
        ) &&
        wrapperSource.contains(
          'typedef ObservedType0 = acp.CanonicalValue<int>;',
        ),
    'aggregate=${aggregate.existsSync()} wrapper=${wrapper.existsSync()}',
  );
  if (Directory('$workspace/pass').existsSync()) {
    Directory('$workspace/pass').deleteSync(recursive: true);
  }
}

Future<void> _rejectionCases(String clientRoot, String workspace) async {
  Future<void> rejects(
    String label,
    String expression,
    List<Map<String, Object?>> imports,
    String reason,
  ) async {
    final report = await _run(
      clientRoot,
      workspace,
      _manifest([_entry('reject.$label', expression, imports)]),
    );
    _expect(
      label,
      report.status == ValidationStatus.rejected &&
          report.entries.single.accepted == false &&
          report.entries.single.reason == reason,
      '${report.status} reason='
      '${report.entries.isEmpty ? null : report.entries.single.reason}',
    );
  }

  await rejects(
    'nullable_rejected',
    'acp.CanonicalValue<int>?',
    _clientImport,
    'nullableType',
  );
  await rejects(
    'function_rejected',
    'void Function(int)',
    const [],
    'functionType',
  );
  await rejects('record_rejected', '(int, String)', const [], 'recordType');
  await rejects(
    'extension_type_rejected',
    'fx.Meters',
    _fixtureImport,
    'extensionTypeErasure',
  );
  await rejects('dynamic_rejected', 'dynamic', const [], 'dynamicType');
  await rejects('object_rejected', 'Object', const [], 'objectType');
  await rejects('never_rejected', 'Never', const [], 'neverType');
  await rejects(
    'nullable_argument_rejected',
    'fx.Box<fx.Dup?>',
    _fixtureImport,
    'nullableType',
  );
  await rejects(
    'nested_extension_type_rejected',
    'fx.Box<fx.Meters>',
    _fixtureImport,
    'extensionTypeErasure',
  );
  await rejects(
    'future_or_outer_rejected',
    'dartAsync.FutureOr<int>',
    _dartAsyncImport,
    'unionType',
  );
  await rejects(
    'dynamic_argument_rejected',
    'fx.Box<dynamic>',
    _fixtureImport,
    'dynamicType',
  );
  await rejects(
    'never_argument_rejected',
    'fx.Box<Never>',
    _fixtureImport,
    'neverType',
  );
  await rejects(
    'object_argument_rejected',
    'fx.Box<Object>',
    _fixtureImport,
    'objectType',
  );

  final nestedFutureOr = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('nested.future_or', 'fx.Box<dartAsync.FutureOr<int>>', [
        ..._fixtureImport,
        ..._dartAsyncImport,
      ]),
    ]),
  );
  _expect(
    'nested_future_or_argument_accepted',
    nestedFutureOr.status == ValidationStatus.ok &&
        nestedFutureOr.entries.single.accepted,
    '${nestedFutureOr.status} '
        '${nestedFutureOr.entries.isEmpty ? null : nestedFutureOr.entries.single.reason}',
  );

  final dartNominal = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('dart.nominal', 'dartAsync.Completer<int>', _dartAsyncImport),
    ]),
  );
  _expect(
    'dart_nominal_class_accepted',
    dartNominal.status == ValidationStatus.ok &&
        dartNominal.entries.single.accepted,
    '${dartNominal.status} '
        '${dartNominal.entries.isEmpty ? null : dartNominal.entries.single.reason}',
  );

  final mixed = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('mixed.good', 'fx.Dup', _fixtureImport),
      _entry('mixed.bad', 'dynamic', const []),
    ]),
  );
  _expect(
    'rejection_does_not_hide_accepted_entries',
    mixed.status == ValidationStatus.rejected &&
        mixed.entries.length == 2 &&
        mixed.entries[0].accepted &&
        !mixed.entries[1].accepted,
    '${mixed.status} ${mixed.entries.map((entry) => entry.accepted).toList()}',
  );
}

Future<void> _analysisFailureCases(String clientRoot, String workspace) async {
  final unknown = await _run(
    clientRoot,
    workspace,
    _manifest([_entry('unknown.type', 'acp.DoesNotExist', _clientImport)]),
  );
  _expect(
    'unknown_type_fails_the_whole_pass',
    unknown.status == ValidationStatus.analysisFailed &&
        unknown.diagnostics.any(
          (diagnostic) => diagnostic.code == 'undefined_class',
        ) &&
        unknown.entries.isEmpty,
    '${unknown.status} ${unknown.diagnostics.map((d) => d.code).toList()}',
  );

  final missingImport = await _run(
    clientRoot,
    workspace,
    _manifest([_entry('missing.import', 'nope.Dup', const [])]),
  );
  _expect(
    'missing_import_fails_the_whole_pass',
    missingImport.status == ValidationStatus.analysisFailed &&
        missingImport.entries.isEmpty,
    '${missingImport.status} ${missingImport.diagnostics.map((d) => d.code).toList()}',
  );

  final oneBadOfTwo = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('good.one', 'fx.Dup', _fixtureImport),
      _entry('bad.one', 'acp.Missing', _clientImport),
    ]),
  );
  _expect(
    'one_broken_entry_does_not_leave_a_partial_success',
    oneBadOfTwo.status == ValidationStatus.analysisFailed &&
        oneBadOfTwo.entries.isEmpty,
    '${oneBadOfTwo.status} entries=${oneBadOfTwo.entries.length}',
  );
}

/// Manifest imports are external libraries of the generated bindings. Only
/// canonical `package:`/`dart:` URIs are accepted, because a wrapper that
/// reaches another library root through a relative path can load the same type
/// twice at runtime while the analyzer still reports `==`.
Future<void> _importPolicyCases(String clientRoot, String workspace) async {
  final fileUri = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry(
        'policy.file',
        'fx.Dup',
        [
          {'uri': 'file:///tmp/elsewhere/fixture_aliases.dart', 'prefix': 'fx'},
        ],
        file: 'src/observe/file.rs',
        line: 7,
        column: 3,
      ),
    ]),
  );
  _expect(
    'file_uri_import_rejected',
    fileUri.status == ValidationStatus.invalidManifest &&
        fileUri.problems.any(
          (problem) => problem.code == 'externalImportScheme',
        ),
    '${fileUri.status} ${fileUri.problems}',
  );
  _expect(
    'file_uri_diagnostic_carries_export_and_owner',
    fileUri.problems.any(
      (problem) =>
          problem.code == 'externalImportScheme' &&
          problem.exportId == 'policy.file' &&
          problem.owner?.file == 'src/observe/file.rs' &&
          problem.owner?.line == 7,
    ),
    '${fileUri.problems.map((problem) => problem.toJson()).toList()}',
  );

  final relative = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry(
        'policy.relative',
        'fx.Dup',
        [
          {
            'uri': '../lib/$_fixtureLibName/fixture_aliases.dart',
            'prefix': 'fx',
          },
        ],
        file: 'src/observe/relative.rs',
        line: 12,
        column: 4,
      ),
    ]),
  );
  _expect(
    'relative_import_rejected',
    relative.status == ValidationStatus.invalidManifest &&
        relative.problems.any(
          (problem) =>
              problem.code == 'externalImportRelative' &&
              problem.exportId == 'policy.relative' &&
              problem.owner?.line == 12,
        ),
    '${relative.status} ${relative.problems.map((problem) => problem.toJson()).toList()}',
  );

  final crossPackage = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('policy.cross_package', 'fx.Dup', [
        {
          'uri':
              'x/../../anywork_client/lib/$_fixtureLibName/fixture_aliases.dart',
          'prefix': 'fx',
        },
      ]),
    ]),
  );
  _expect(
    'cross_package_relative_import_rejected',
    crossPackage.status == ValidationStatus.invalidManifest &&
        crossPackage.problems.any(
          (problem) => problem.code == 'externalImportRelative',
        ),
    '${crossPackage.status} ${crossPackage.problems}',
  );

  final dartUri = await _run(
    clientRoot,
    workspace,
    _manifest([
      _entry('policy.dart', 'dartAsync.Completer<int>', [
        {'uri': 'dart:async', 'prefix': 'dartAsync'},
      ]),
    ]),
  );
  _expect(
    'dart_uri_import_allowed',
    dartUri.status == ValidationStatus.ok && dartUri.entries.single.accepted,
    '${dartUri.status} ${dartUri.toJson()['summary']}',
  );
}

/// Regression for the runtime hazard behind the import policy: a wrapper living
/// in the tool workspace (outside `lib/`) that imports the same fixture through
/// a relative path and through `package:` gets two distinct classes, while the
/// analyzer reports `==` for the type. The policy above prevents emitting it.
Future<void> _runtimeSplitWitnessCase(
  String clientRoot,
  String workspace,
  String fixtureDir,
) async {
  final witnessDir = Directory('$workspace/split_witness')
    ..createSync(recursive: true);
  final target = '$fixtureDir/fixture_aliases.dart';
  final relative = _relativeUri(witnessDir.path, target);
  final witness = File('${witnessDir.path}/witness.dart');
  witness.writeAsStringSync(
    "import '$relative' as rel;\n"
    "import 'package:anywork_client/$_fixtureLibName/fixture_aliases.dart' as pkg;\n"
    '\n'
    'void main() {\n'
    '  final same = identical(pkg.Dup, rel.Dup);\n'
    '  final equal = pkg.Dup == rel.Dup;\n'
    "  print('identical=' + same.toString() + ' equals=' + equal.toString());\n"
    '}\n',
  );
  final result = await Process.run(Platform.resolvedExecutable, [
    'run',
    witness.path,
  ], workingDirectory: clientRoot);
  _expect(
    'runtime_split_witness_shows_duplicate_class',
    result.exitCode == 0 && '${result.stdout}'.contains('identical=false'),
    'exit=${result.exitCode} stdout=${result.stdout} stderr=${result.stderr}',
  );
}

String _relativeUri(String fromDir, String targetFile) {
  final from = fromDir.split('/').where((part) => part.isNotEmpty).toList();
  final to = targetFile.split('/').where((part) => part.isNotEmpty).toList();
  var common = 0;
  while (common < from.length &&
      common < to.length &&
      from[common] == to[common]) {
    common++;
  }
  final buffer = StringBuffer();
  for (var index = common; index < from.length; index++) {
    buffer.write('../');
  }
  buffer.write(to.skip(common).join('/'));
  return buffer.toString();
}

void _registryCases() {
  final duplicate = checkObservationBindingTypes(const [
    ObservationBinding<int>(exportId: 'first', type: int, value: 1),
    ObservationBinding<int>(exportId: 'second', type: int, value: 2),
  ]);
  _expect(
    'runtime_registry_detects_duplicate_type',
    duplicate.duplicates.length == 1 &&
        duplicate.duplicates.single.firstExportId == 'first' &&
        duplicate.duplicates.single.duplicateExportId == 'second',
    '${duplicate.duplicates}',
  );

  var threw = false;
  try {
    buildObservationBindingMap(const [
      ObservationBinding<int>(exportId: 'first', type: int, value: 1),
      ObservationBinding<int>(exportId: 'second', type: int, value: 2),
    ]);
  } on DuplicateObservationBindingType {
    threw = true;
  }
  _expect('runtime_registry_never_overwrites', threw);

  final unique = buildObservationBindingMap(const [
    ObservationBinding<int>(exportId: 'int.binding', type: int, value: 7),
    ObservationBinding<int>(exportId: 'string.binding', type: String, value: 9),
  ]);
  _expect(
    'runtime_registry_builds_map_for_unique_types',
    unique.length == 2 && unique[int] == 7 && unique[String] == 9,
    '$unique',
  );
}

void _extensionTypeErasureCase() {
  _expect(
    'local_extension_type_erases_to_int',
    _LocalMeters == int,
    '$_LocalMeters',
  );
  final duplicate = checkObservationBindingTypes([
    ObservationBinding<int>(exportId: 'meters', type: _LocalMeters, value: 1),
    const ObservationBinding<int>(exportId: 'int', type: int, value: 2),
  ]);
  _expect(
    'runtime_registry_catches_erasure_collision',
    duplicate.duplicates.length == 1,
    '${duplicate.duplicates}',
  );
}
