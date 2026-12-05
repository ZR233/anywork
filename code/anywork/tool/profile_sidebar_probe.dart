import 'dart:convert';
import 'dart:io';

import 'package:flutter_driver/flutter_driver.dart';

const commandTimeout = Duration(seconds: 20);
const searchText = 'Fixture conversation';
const sparseSearch = 'Fixture conversation 00009';
const emptySearch = 'Sidebar profile no matching title';

Future<void> main(List<String> args) async {
  if (args.length < 7 || args.length > 9) {
    throw const FormatException(
      'usage: profile_sidebar_probe.dart GUI_LOG INVENTORY OUTPUT PID SECONDS ROUNDS MODE [CYCLES [ACTIVE_AGENTS]]',
    );
  }
  final log = File(args[0]).readAsStringSync();
  final vm = RegExp(
    r'The Dart VM service is listening on (http://127\.0\.0\.1:\d+/[^\s]*)',
  ).allMatches(log).last.group(1)!;
  final endpoint = Uri.parse(vm)
      .replace(scheme: 'ws', path: '${Uri.parse(vm).path}ws');
  final inventory =
      jsonDecode(File(args[1]).readAsStringSync()) as Map<String, dynamic>;
  final output = File(args[2]);
  final pid = int.parse(args[3]);
  final seconds = int.parse(args[4]);
  final rounds = int.parse(args[5]);
  final mode = args[6];
  final cycles = args.length >= 8 ? int.parse(args[7]) : 0;
  final activeAgents = args.length == 9 ? int.parse(args[8]) : 0;
  if (!(const {
    'folded',
    'expanded',
    'search',
    'search-sparse',
    'search-empty',
    'archived',
  }.contains(mode))) {
    throw FormatException('Unknown sidebar profile mode: $mode');
  }
  if (pid < 1 || seconds < 1 || rounds < 1) {
    throw const FormatException('PID, seconds and rounds must be positive');
  }
  if (cycles < 0 || (cycles != 0 && mode != 'expanded')) {
    throw const FormatException('Interaction cycles require expanded mode');
  }
  if (!(const {0, 1, 5}.contains(activeAgents)) ||
      (activeAgents > 0 && (mode != 'expanded' || cycles != 0))) {
    throw const FormatException('Use 0, 1 or 5 active agents in expanded mode');
  }
  final rows = (inventory['directory'] as List).cast<Map<String, dynamic>>();
  final primary =
      rows.firstWhere((row) => row['workspace'] == 'primary')['workspaceId']
          as String;
  final driver = await FlutterDriver.connect(
    dartVmServiceUrl: endpoint.toString(),
    printCommunication: false,
    logCommunicationToFile: false,
  ).timeout(commandTimeout);

  Future<Map<String, dynamic>> observe([
    String action = 'state',
    Map<String, String> args = const {},
  ]) async {
    final response = await driver.serviceClient
        .callServiceExtension(
          'ext.anywork.sidebarProfile',
          isolateId: driver.appIsolate.id!,
          args: {'action': action, ...args},
        )
        .timeout(commandTimeout);
    return response.json ??
        (throw StateError('Profile probe response was empty'));
  }

  Future<Map<String, dynamic>> waitForState(
    String label,
    bool Function(Map<String, dynamic>) ready,
  ) async {
    final deadline = DateTime.now().add(commandTimeout);
    while (true) {
      final state = await observe();
      if (ready(state)) return state;
      if (DateTime.now().isAfter(deadline)) {
        throw StateError('Sidebar profile did not reach $label');
      }
      await Future<void>.delayed(const Duration(milliseconds: 100));
    }
  }

  Future<void> search([String text = searchText]) async {
    await driver.tap(
      find.byValueKey('sidebar-search'),
      timeout: commandTimeout,
    );
    await driver.enterText(text, timeout: commandTimeout);
    await waitForState('search results', (state) => _hasSearch(state, text));
  }

  Future<void> returnToStartPage() async {
    await driver.tap(
      find.byValueKey('sidebar-new-session'),
      timeout: commandTimeout,
    );
    await waitForState('no selected conversation', (state) {
      return state['selectedThread'] == null;
    });
  }

  final report = <String, dynamic>{
    'inventory': inventory,
    'pid': pid,
    'mode': mode,
    'secondsPerRound': seconds,
    'roundsRequested': rounds,
    'cyclesRequested': cycles,
    'activeAgents': activeAgents,
    'rounds': <Map<String, dynamic>>[],
  };
  final lifecycleFile = File('${output.path}.lifecycle.ndjson');
  final openResources = <(String, String, String), Map<String, dynamic>>{};
  lifecycleFile.writeAsStringSync('');
  Future<Map<String, int>> collectLifecycle() async {
    final lifecycle = await observe('drainLifecycle');
    final events = (lifecycle['events'] as List).cast<Map<String, dynamic>>();
    if (events.isNotEmpty) {
      lifecycleFile.writeAsStringSync(
        '${events.map(jsonEncode).join('\n')}\n',
        mode: FileMode.append,
      );
    }
    for (final event in events) {
      final identity = (
        event['id'] as String,
        (event['scope'] as List).join('/'),
        event['owner'] as String,
      );
      if (event['phase'] == 'releaseCompleted') {
        openResources.remove(identity);
      } else {
        openResources[identity] = event;
      }
    }
    final byOwner = <String, int>{};
    for (final event in openResources.values) {
      final owner = event['owner'] as String;
      if (owner.startsWith('thread-directory:') ||
          owner.contains('sessionCosts:')) {
        final key = '${event['ownership']}/${event['phase']}/$owner';
        byOwner.update(key, (count) => count + 1, ifAbsent: () => 1);
      }
    }
    return byOwner;
  }

  Future<Map<String, int>> waitForOwners(Map<String, int> expected) async {
    final deadline = DateTime.now().add(commandTimeout);
    while (true) {
      final owners = await collectLifecycle();
      if ((owners.length == expected.length &&
              expected.entries.every(
                (entry) => owners[entry.key] == entry.value,
              )) ||
          DateTime.now().isAfter(deadline)) {
        return owners;
      }
      await Future<void>.delayed(const Duration(milliseconds: 100));
    }
  }

  void save() => output.writeAsStringSync(
    const JsonEncoder.withIndent('  ').convert(report),
  );

  try {
    await driver.runUnsynchronized(() async {
      final project = find.byValueKey('project-expand-$primary');
      await driver.waitFor(
        find.byValueKey('sidebar-search'),
        timeout: commandTimeout,
      );
      report['initial'] = await observe();
      final firstResult = Stopwatch()..start();
      switch (mode) {
        case 'expanded':
          await driver.waitFor(project, timeout: commandTimeout);
          await driver.tap(project, timeout: commandTimeout);
        case 'search' || 'search-sparse' || 'search-empty':
          await search(switch (mode) {
            'search-sparse' => sparseSearch,
            'search-empty' => emptySearch,
            _ => searchText,
          });
        case 'archived':
          await driver.tap(
            find.byValueKey('sidebar-archived'),
            timeout: commandTimeout,
          );
      }
      report['opened'] = await waitForState(mode, (state) {
        final windows = (state['windows'] as List).cast<Map<String, dynamic>>();
        final ready = switch (mode) {
          'expanded' => windows.any(
            (window) =>
                window['project'] == primary && (window['rows'] as int) > 0,
          ),
          'search' => _hasSearch(state),
          'search-sparse' => _hasSearch(state, sparseSearch),
          'search-empty' => _hasSearch(state, emptySearch),
          'archived' => windows.any((window) => window['archived'] == true),
          _ => (state['projectConnectors'] as List).isNotEmpty,
        };
        return ready && (state['viewportHeight'] as num? ?? 0) > 0;
      });
      report['firstResultUs'] = firstResult.elapsedMicroseconds;
      if (mode == 'expanded' && activeAgents == 0 && cycles == 0) {
        Map<String, dynamic>? ordinaryWindow(Map<String, dynamic> state) =>
            (state['windows'] as List)
                .cast<Map<String, dynamic>>()
                .where(
                  (window) =>
                      window['project'] == primary &&
                      window['pinnedOnly'] == false,
                )
                .singleOrNull;
        final pages = <Map<String, dynamic>>[];
        report['pagination'] = pages;
        final more = find.byValueKey('sidebar-more-$primary');
        final viewport = find.byValueKey('sidebar-project-tree');
        var state = report['opened'] as Map<String, dynamic>;
        for (var request = 0; request < 5; request++) {
          final previous = ordinaryWindow(state);
          if (previous == null || previous['hasNext'] != true) break;
          await driver.scrollUntilVisible(
            viewport,
            more,
            dyScroll: -430,
            timeout: const Duration(seconds: 60),
          );
          await driver.tap(more, timeout: commandTimeout);
          state = await waitForState('larger or later directory page', (state) {
            final current = ordinaryWindow(state);
            return current != null &&
                (current['before'] != previous['before'] ||
                    current['limit'] != previous['limit']);
          });
          pages.add(ordinaryWindow(state)!);
        }
        if (pages.isNotEmpty) await observe('animate', {'fraction': '0'});
      }
      if (activeAgents > 0) {
        final visible = await waitForState('enough visible rows', (state) {
          return (state['visibleRows'] as List).length >= activeAgents;
        });
        final ids = (visible['visibleRows'] as List).cast<String>().take(
          activeAgents,
        );
        for (final (index, id) in ids.indexed) {
          final row = find.byValueKey('thread-row-$id');
          final input = find.byValueKey('composer-input');
          final submit = find.byValueKey('composer-submit');
          await driver.tap(row, timeout: commandTimeout);
          await waitForState('selected conversation $id', (state) {
            return state['selectedThread'] == id;
          });
          await driver.tap(input, timeout: commandTimeout);
          await driver.enterText(
            'Sidebar profile agent ${index + 1}',
            timeout: commandTimeout,
          );
          await driver.tap(submit, timeout: commandTimeout);
          await waitForState('streaming conversation $id', (state) {
            return (state['runningRows'] as List).contains(id);
          });
        }
        await returnToStartPage();
        report['streaming'] = await waitForState('all streams active', (state) {
          return (state['runningRows'] as List).toSet().containsAll(ids);
        });
      }
      await observe('idle');
      save();
      for (var round = 1; round <= rounds; round++) {
        await Future<void>.delayed(const Duration(seconds: 3));
        await observe('resetFrames');
        final before = await observe();
        final pidstat = await Process.run(
          'pidstat',
          ['-h', '-u', '-r', '-t', '-p', '$pid', '1', '$seconds'],
          environment: {'LC_ALL': 'C'},
        );
        if (pidstat.exitCode != 0) {
          throw StateError('pidstat failed: ${pidstat.stderr}');
        }
        final raw = File('${output.path}.round-$round.pidstat');
        raw.writeAsStringSync(pidstat.stdout as String);
        final after = await observe('frames');
        (report['rounds'] as List).add({
          'round': round,
          'before': before,
          'after': after,
        });
        save();
        if (activeAgents > 0 &&
            [
              (before['runningRows'] as List),
              (after['runningRows'] as List),
            ].any((running) => running.length != activeAgents)) {
          throw StateError('Active stream count changed in round $round');
        }
      }

      final beforeScroll = await observe('resetFrames');
      if ((beforeScroll['maxExtent'] as num? ?? 0) > 0) {
        await observe('animate', {'fraction': '1'});
        report['bottom'] = await observe();
        await observe('animate', {'fraction': '0'});
        report['top'] = await observe();
        await Future<void>.delayed(const Duration(milliseconds: 1200));
        report['scrollFrames'] = (await observe('frames'))['frames'];
        report['afterScroll'] = await observe();
        save();
      }
      final screenshot = await driver.screenshot();
      File('${output.path}.png').writeAsBytesSync(screenshot);
      if (cycles > 0) {
        await returnToStartPage();
        final baseline = await waitForState(
          'two visible conversation rows',
          (state) => (state['visibleRows'] as List).length >= 2,
        );
        report['interactionBaseline'] = baseline;
        final baselineOwners = await collectLifecycle();
        report['interactionBaselineOwners'] = baselineOwners;
        final ids = (baseline['visibleRows'] as List).cast<String>().take(2);
        final samples = <Map<String, dynamic>>[];
        report['interactions'] = samples;
        for (var cycle = 1; cycle <= cycles; cycle++) {
          await observe('animate', {'fraction': '1'});
          await observe('animate', {'fraction': '0'});
          await search();
          await driver.tap(
            find.byValueKey('sidebar-search-clear'),
            timeout: commandTimeout,
          );
          await waitForState(
            'unfiltered project',
            (state) => !_hasSearch(state),
          );
          await driver.tap(project, timeout: commandTimeout);
          await waitForState('folded primary project', (state) {
            return !(state['windows'] as List).cast<Map<String, dynamic>>().any(
              (window) => window['project'] == primary,
            );
          });
          await driver.tap(project, timeout: commandTimeout);
          for (final id in ids) {
            final row = find.byValueKey('thread-row-$id');
            await driver.waitFor(row, timeout: commandTimeout);
            await driver.tap(row, timeout: commandTimeout);
            await waitForState('selected conversation $id', (state) {
              return state['selectedThread'] == id;
            });
          }
          await returnToStartPage();
          await observe('hover', {'threadId': ids.first});
          final hovered = await waitForState('hover cost demand', (state) {
            return (state['topics'] as Map)['sessionCosts:${ids.first}'] == 1;
          });
          await observe('leave');
          final settled = await waitForState('original sidebar resources', (
            state,
          ) {
            return _resourceSignature(state) == _resourceSignature(baseline);
          });
          final owners = await waitForOwners(baselineOwners);
          samples.add({
            'cycle': cycle,
            'hovered': hovered,
            'settled': settled,
            'owners': owners,
          });
          save();
          if (baselineOwners.length != owners.length ||
              baselineOwners.entries.any(
                (entry) => owners[entry.key] != entry.value,
              )) {
            throw StateError('Client resources did not settle in cycle $cycle');
          }
        }
      }
    });
  } on Object catch (error) {
    report['error'] = error.toString().replaceAll(endpoint.toString(), '[VM]');
    save();
    rethrow;
  } finally {
    try {
      await collectLifecycle();
    } finally {
      try {
        await driver.serviceClient
            .callServiceExtension(
              'ext.anywork.requestExit',
              isolateId: driver.appIsolate.id!,
            )
            .timeout(commandTimeout);
      } finally {
        await driver.close();
      }
    }
  }
}

bool _hasSearch(Map<String, dynamic> state, [String text = searchText]) =>
    (state['windows'] as List).cast<Map<String, dynamic>>().any(
      (window) => window['search'] == text,
    );

String _resourceSignature(Map<String, dynamic> state) {
  final topics =
      (state['topics'] as Map).entries
          .map((entry) => '${entry.key}:${entry.value}')
          .toList()
        ..sort();
  final windows = (state['windows'] as List).map(jsonEncode).toList()..sort();
  return jsonEncode([
    state['commandObservers'],
    state['selectedThread'],
    topics,
    windows,
  ]);
}
