/// CLI for the generation-time observation type check.
///
/// ```sh
/// cd code/anywork
/// dart run tool/observation_type_check/cli.dart --manifest=<file.json> [--out=report.json]
/// ```
library;

import 'dart:convert';
import 'dart:io';

import 'observation_type_check.dart';
import 'ownership.dart';
import 'paths.dart';

Future<void> main(List<String> args) async {
  final options = <String, String>{};
  for (final arg in args) {
    if (!arg.startsWith('--')) {
      continue;
    }
    final index = arg.indexOf('=');
    if (index < 0) {
      options[arg.substring(2)] = 'true';
    } else {
      options[arg.substring(2, index)] = arg.substring(index + 1);
    }
  }

  if (options.containsKey('ownership')) {
    // Separate syntax-only mode: no AnalysisContextCollection and no writes.
    final input = jsonDecode(
      await stdin.transform(utf8.decoder).join(),
    ) as Map<String, Object?>;
    final report = checkOwnership(
      source: input['source'] as String,
      path: input['path'] as String,
      canonical: input['canonical'] as Map<String, Object?>,
    );
    stdout.writeln(jsonEncode(report));
    exitCode = report['owned'] == true ? 0 : 1;
    return;
  }
  final manifestPath = options['manifest'];
  if (manifestPath == null) {
    stderr.writeln(
      'usage: dart run tool/observation_type_check/cli.dart '
      '--manifest=<path> [--client=<dir>] [--workspace=<dir>] [--out=<path>] [--keep]',
    );
    exitCode = 64;
    return;
  }
  final manifestFile = File(manifestPath);
  if (!manifestFile.existsSync()) {
    stderr.writeln('manifest not found: $manifestPath');
    exitCode = 64;
    return;
  }

  final clientRoot = options['client'] ?? defaultClientRoot();
  final workspace = options['workspace'] ?? defaultWorkspace(clientRoot);
  final report = await validateObservationTypesJson(
    manifestJson: manifestFile.readAsStringSync(),
    clientRoot: clientRoot,
    workspaceDir: workspace,
    keepWorkspace: options.containsKey('keep'),
    verifySource: options['verify-source'] == null
        ? null
        : File(options['verify-source']!).readAsStringSync(),
    verifyPath: options['verify-path'],
  );

  final encoded = const JsonEncoder.withIndent('  ').convert(report.toJson());
  final out = options['out'];
  if (out != null) {
    File(out).writeAsStringSync('$encoded\n');
  }

  stdout.writeln('status=${report.status.name} ${report.toJson()['summary']}');
  for (final problem in report.problems) {
    stdout.writeln('problem: ${problem.code}: ${problem.message}');
  }
  for (final diagnostic in report.diagnostics) {
    stdout.writeln(
      'diagnostic: ${diagnostic.severity} ${diagnostic.code} '
      '@${diagnostic.path}:${diagnostic.offset} ${diagnostic.message}',
    );
  }
  for (final entry in report.entries.where((entry) => !entry.accepted)) {
    stdout.writeln(
      'rejected: ${entry.exportId} (${entry.owner.file}:${entry.owner.line}:'
      '${entry.owner.column}) ${entry.reason}: ${entry.detail}',
    );
  }
  for (final conflict in report.conflicts) {
    stdout.writeln(
      'conflict: ${conflict.first.exportId} '
      '(${conflict.first.owner.file}:${conflict.first.owner.line}:'
      '${conflict.first.owner.column}) == ${conflict.second.exportId} '
      '(${conflict.second.owner.file}:${conflict.second.owner.line}:'
      '${conflict.second.owner.column}) type=${conflict.displayString}',
    );
  }

  exitCode = switch (report.status) {
    ValidationStatus.ok => 0,
    ValidationStatus.rejected || ValidationStatus.conflicts => 1,
    ValidationStatus.invalidManifest => 2,
    ValidationStatus.analysisFailed => 3,
  };
}
