import 'dart:convert';
import 'dart:io';

import 'package:anywork_client/observation_requests.dart'
    show StudioObservation;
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
    'startup',
    'lifecycle',
  }.contains(mode))) {
    throw FormatException('Unknown sidebar profile mode: $mode');
  }
  if (pid < 1 || seconds < 1 || rounds < 1) {
    throw const FormatException('PID, seconds and rounds must be positive');
  }
  if (cycles < 0 ||
      (cycles != 0 && mode != 'expanded' && mode != 'lifecycle') ||
      (mode == 'lifecycle' && cycles == 0)) {
    throw const FormatException(
      'Specify cycles for expanded or lifecycle mode',
    );
  }
  if (!(const {0, 1, 5}.contains(activeAgents)) ||
      (activeAgents > 0 && (mode != 'expanded' || cycles != 0))) {
    throw const FormatException('Use 0, 1 or 5 active agents in expanded mode');
  }
  final rows = (inventory['directory'] as List).cast<Map<String, dynamic>>();
  final primary =
      rows.firstWhere((row) => row['workspace'] == 'primary')['workspaceId']
          as String;
  final standalone =
      rows.firstWhere((row) => row['workspace'] == 'standalone')['workspaceId']
          as String;
  final hasThreadPins = (inventory['pinned'] as List).isNotEmpty;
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
  Future<Map<String, int>> collectLifecycle({bool all = false}) async {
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
      if (all || _directoryResource(owner)) {
        final key = '${event['ownership']}/${event['phase']}/$owner';
        byOwner.update(key, (count) => count + 1, ifAbsent: () => 1);
      }
    }
    return byOwner;
  }

  Future<Map<String, dynamic>> waitForGroupPage({
    String? text,
    bool archived = false,
    int page = 0,
  }) async {
    final deadline = DateTime.now().add(commandTimeout);
    while (true) {
      final state = await observe();
      final windows = _windows(state);
      if (state['projectOrder'] case final List<Object?> order) {
        final eligible = {
          for (final row in rows)
            if (row['archived'] == archived && (row['threads'] as int) > 0)
              row['workspaceId'] as String,
        };
        final expected = text == emptySearch
            ? const <String>[]
            : text == sparseSearch
            ? [primary]
            : [
                if (eligible.contains(primary)) primary,
                for (final id in order.cast<String>())
                  if (id != primary && eligible.contains(id)) id,
              ];
        final pageIds = expected.skip(page * 12).take(12).toList();
        final group = windows.where((window) => window['grouped'] == true);
        final rowWindows = windows.where((window) => window['grouped'] != true);
        final mounted = (state['projectConnectors'] as List).cast<String>();
        final mountedProjects = mounted
            .where((id) => id != standalone)
            .toList();
        final rowProjects = <String>{...mounted};
        final ready =
            group.length == 1 &&
            (group.single['before'] == null) == (page == 0) &&
            _sameIds(group.single['workspacePins'] as List, [primary]) &&
            _sameIds(group.single['workspaceIds'] as List, pageIds) &&
            group.single['hasNext'] == (expected.length > (page + 1) * 12) &&
            (pageIds.isEmpty
                ? mountedProjects.isEmpty
                : mountedProjects.isNotEmpty &&
                      mountedProjects.every(pageIds.contains)) &&
            windows.every(
              (window) =>
                  window['search'] == text && window['archived'] == archived,
            ) &&
            rowWindows.length == rowProjects.length * (hasThreadPins ? 2 : 1) &&
            rowProjects.every((id) {
              final observed = rowWindows.where(
                (window) => window['project'] == id,
              );
              return observed
                          .where((window) => window['pinnedOnly'] == false)
                          .length ==
                      1 &&
                  observed
                          .where((window) => window['pinnedOnly'] == true)
                          .length ==
                      (hasThreadPins ? 1 : 0);
            });
        if (ready) {
          final expectedRows = switch (text) {
            emptySearch => 0,
            sparseSearch => 1,
            _ => null,
          };
          if (expectedRows == null || state['loadedRows'] == expectedRows) {
            final owners = await collectLifecycle();
            if (!_pending(owners)) return state;
          }
        }
      } else if (windows.isNotEmpty &&
          windows.every(
            (window) =>
                window['search'] == text && window['archived'] == archived,
          )) {
        // Older applications have no group observation or project-order field.
        return state;
      }
      if (DateTime.now().isAfter(deadline)) {
        throw StateError(
          'Directory query did not settle for ${text ?? "archive"}, page ${page + 1}: ${jsonEncode(state)}',
        );
      }
      await Future<void>.delayed(const Duration(milliseconds: 100));
    }
  }

  Future<Map<String, Object?>> memory() async {
    final vm = await driver.serviceClient.getMemoryUsage(driver.appIsolate.id!);
    final status = File('/proc/$pid/status').readAsStringSync();
    int? statusValue(String key) => int.tryParse(
      RegExp(
            '^$key:\\s+(\\d+)',
            multiLine: true,
          ).firstMatch(status)?.group(1) ??
          '',
    );
    final stat = File('/proc/$pid/stat').readAsStringSync();
    final processFields = stat.substring(stat.lastIndexOf(') ') + 2).split(' ');
    final io = File('/proc/$pid/io').readAsStringSync();
    int? ioValue(String key) => int.tryParse(
      RegExp('^$key:\\s+(\\d+)', multiLine: true).firstMatch(io)?.group(1) ??
          '',
    );
    return {
      'rssKiB': statusValue('VmRSS'),
      'peakRssKiB': statusValue('VmHWM'),
      'nativeThreads': statusValue('Threads'),
      'cpuTicks': int.parse(processFields[11]) + int.parse(processFields[12]),
      'readCalls': ioValue('syscr'),
      'readCharacters': ioValue('rchar'),
      'storageReadBytes': ioValue('read_bytes'),
      'dartHeapBytes': vm.heapUsage,
      'dartHeapCapacityBytes': vm.heapCapacity,
      'dartExternalBytes': vm.externalUsage,
    };
  }

  Future<String> search([String text = searchText]) async {
    await driver.tap(
      find.byValueKey('sidebar-search'),
      timeout: commandTimeout,
    );
    await driver.enterText(text, timeout: commandTimeout);
    return text;
  }

  Future<Map<String, int>> waitForOwners(
    Map<String, int> expected, {
    bool all = false,
  }) async {
    final deadline = DateTime.now().add(commandTimeout);
    while (true) {
      final owners = await collectLifecycle(all: all);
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

  Future<Map<String, int>> waitForSettledOwners({bool all = false}) async {
    final deadline = DateTime.now().add(commandTimeout);
    while (true) {
      final owners = await collectLifecycle(all: all);
      if (!_pending(owners)) return owners;
      if (DateTime.now().isAfter(deadline)) {
        throw StateError('Resources still awaiting release: $owners');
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
      if (mode == 'startup') {
        final expected = Platform.environment['ANYWORK_PROFILE_STARTUP_THREAD'];
        report['startup'] = await waitForState('startup selection', (state) {
          return state['selectedThread'] == expected &&
              state['readyThread'] == expected &&
              state['navigationFrameUs'] is int &&
              (expected == null || state['restoredThreadFrameUs'] is int);
        });
        final wireBytes =
            (report['startup'] as Map)['startupWireBytes'] as List;
        if (wireBytes.isEmpty ||
            wireBytes.any((bytes) => bytes is! int || bytes <= 0)) {
          throw StateError('The startup bridge response was not observed');
        }
        report['memory'] = await memory();
        save();
        return;
      }
      if (mode == 'lifecycle') {
        final primaryWindow = await waitForState('initial directory', (state) {
          return _windows(state).isNotEmpty;
        });
        if (!_windows(primaryWindow)
            .any((window) => window['project'] == primary)) {
          await driver.tap(project, timeout: commandTimeout);
        }
        List<String> targets(Map<String, dynamic> state) {
          final projectRows = _windows(state)
              .where((window) => window['project'] == primary)
              .expand((window) => (window['threadIds'] as List).cast<String>())
              .toSet();
          return (state['visibleRows'] as List)
              .cast<String>()
              .where(projectRows.contains)
              .take(2)
              .toList();
        }

        final baseline = await waitForState('two visible project threads', (
          state,
        ) {
          return targets(state).length == 2 && state['selectedThread'] == null;
        });
        final ids = targets(baseline);
        final coldOwners = await waitForSettledOwners(all: true);
        final baselineDemands = baseline['observationDemands'] as Map;
        report['interactionBaseline'] = baseline;
        report['interactionColdOwners'] = coldOwners;
        final warmup = <Map<String, dynamic>>[];
        final samples = <Map<String, dynamic>>[];
        report['interactionWarmup'] = warmup;
        report['interactions'] = samples;
        for (var index = 0; index < ids.length + cycles; index++) {
          final warming = index < ids.length;
          final id = ids[index % ids.length];
          final sessionId = (baseline['rowSessions'] as Map)[id] as String;
          await driver.tap(
            find.byValueKey('thread-row-$id'),
            timeout: commandTimeout,
          );
          final opened = await waitForState('open thread $id', (state) {
            return state['selectedThread'] == id &&
                state['readyThread'] == id &&
                state['timelineThread'] == id &&
                (state['observationDemands']
                        as Map)['sessionAgents:$sessionId'] ==
                    1;
          });
          final active = await collectLifecycle(all: true);
          if (!active.keys.any(
            (key) => key.endsWith('/acquired/conversation-feed'),
          )) {
            throw StateError('Thread $id did not acquire a conversation feed');
          }
          await returnToStartPage();
          final settled = await waitForState('closed thread $id', (state) {
            report['lastCloseObservation'] = state;
            final demands = state['observationDemands'] as Map;
            return state['readyThread'] == null &&
                state['timelineThread'] == null &&
                state['commandObservers'] == baseline['commandObservers'] &&
                demands.length == baselineDemands.length &&
                baselineDemands.entries.every(
                  (entry) => demands[entry.key] == entry.value,
                );
          });
          final expectedOwners = {
            ...coldOwners,
            // The Client retains one metadata mirror for each visited thread.
            // The visible feed, member and cost leases must still retire each time.
            'null/acquired/conversation-directory': warming
                ? index + 1
                : ids.length,
          };
          final owners = await waitForOwners(expectedOwners, all: true);
          if (owners.length != expectedOwners.length ||
              expectedOwners.entries.any(
                (entry) => owners[entry.key] != entry.value,
              )) {
            throw StateError(
              'Client resources did not settle after closing $id: $owners',
            );
          }
          if (index == ids.length - 1) {
            report['interactionBaselineOwners'] = owners;
          }
          (warming ? warmup : samples).add({
            'cycle': warming ? index + 1 : index - ids.length + 1,
            'thread': id,
            'opened': opened['observationDemands'],
            'settled': settled['observationDemands'],
            'owners': owners,
          });
          save();
        }
        return;
      }
      final firstResult = Stopwatch()..start();
      String? queryText;
      final activeIds = <String>[];
      switch (mode) {
        case 'expanded':
          await driver.waitFor(project, timeout: commandTimeout);
          await driver.tap(project, timeout: commandTimeout);
        case 'search' || 'search-sparse' || 'search-empty':
          queryText = await search(switch (mode) {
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
      report['opened'] = mode == 'archived' || queryText != null
          ? await waitForGroupPage(
              text: queryText,
              archived: mode == 'archived',
            )
          : await waitForState(mode, (state) {
              final windows = (state['windows'] as List)
                  .cast<Map<String, dynamic>>();
              final ready = switch (mode) {
                'expanded' => windows.any(
                  (window) =>
                      window['project'] == primary &&
                      (window['rows'] as int) > 0,
                ),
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
        activeIds.addAll(ids);
        report['activeThreads'] = activeIds;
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
          return _sameSet(state['runningRows'] as List, activeIds);
        });
      }
      await observe('idle');
      report['samplingStartsAt'] = DateTime.now().toUtc().toIso8601String();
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
            ].any((running) => !_sameSet(running, activeIds))) {
          throw StateError('Active stream identities changed in round $round');
        }
      }
      if (mode == 'archived' || mode == 'search') {
        File('${output.path}.first-page.png')
            .writeAsBytesSync(await driver.screenshot());
        final pages = <Map<String, dynamic>>[];
        report['workspacePages'] = pages;
        final next = find.byValueKey('sidebar-workspaces-next');
        final previous = find.byValueKey('sidebar-workspaces-previous');
        var state = report['opened'] as Map<String, dynamic>;
        var page = 0;
        while (true) {
          final group = _windows(state)
              .where((window) => window['grouped'] == true);
          if (group.isEmpty) break;
          pages.add(group.single);
          if (group.single['hasNext'] != true) break;
          await driver.tap(next, timeout: commandTimeout);
          state = await waitForGroupPage(
            text: queryText,
            archived: mode == 'archived',
            page: ++page,
          );
        }
        if (page > 0) {
          await driver.tap(previous, timeout: commandTimeout);
          final restored = await waitForGroupPage(
            text: queryText,
            archived: mode == 'archived',
            page: page - 1,
          );
          report['previousWorkspacePage'] = _windows(restored)
              .singleWhere((window) => window['grouped'] == true);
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
          (state) =>
              (state['visibleRows'] as List).length >= 2 &&
              (state['visibleRows'] as List)
                  .take(2)
                  .every((id) => (state['rowSessions'] as Map).containsKey(id)),
        );
        report['interactionBaseline'] = baseline;
        final baselineOwners = await waitForSettledOwners();
        report['interactionBaselineOwners'] = baselineOwners;
        report['interactionBaselineMemory'] = await memory();
        final ids = (baseline['visibleRows'] as List).cast<String>().take(2);
        final sessionId = (baseline['rowSessions'] as Map)[ids.first] as String;
        final samples = <Map<String, dynamic>>[];
        report['interactions'] = samples;
        for (var cycle = 1; cycle <= cycles; cycle++) {
          await observe('animate', {'fraction': '1'});
          await observe('animate', {'fraction': '0'});
          await waitForGroupPage(text: await search());
          await driver.tap(
            find.byValueKey('sidebar-search-clear'),
            timeout: commandTimeout,
          );
          await waitForState(
            'unfiltered project',
            (state) => _windows(state).every(
              (window) => window['search'] == null && window['grouped'] != true,
            ),
          );
          await driver.tap(project, timeout: commandTimeout);
          await waitForState('folded primary project', (state) {
            return !(state['windows'] as List).cast<Map<String, dynamic>>().any(
              (window) => window['project'] == primary,
            );
          });
          await driver.tap(project, timeout: commandTimeout);
          final id = ids.first;
          final row = find.byValueKey('thread-row-$id');
          await driver.waitFor(row, timeout: commandTimeout);
          final wasPinned = (baseline['threadPins'] as List).contains(id);
          await observe('hover', {'threadId': id});
          final pin = find.byValueKey('thread-pin-$id');
          await driver.tap(pin, timeout: commandTimeout);
          await waitForState('session pin changed', (state) {
            return (state['threadPins'] as List).contains(id) != wasPinned;
          });
          await observe('hover', {'threadId': id});
          await driver.tap(pin, timeout: commandTimeout);
          await waitForState('original session pin', (state) {
            return (state['threadPins'] as List).contains(id) == wasPinned;
          });
          await observe('leave');
          await observe('hover', {'threadId': id});
          await driver.tap(
            find.byValueKey('thread-menu-$id'),
            timeout: commandTimeout,
          );
          await driver.tap(
            find.byValueKey('thread-archive-$id'),
            timeout: commandTimeout,
          );
          await driver.tap(
            find.byValueKey('thread-archive-confirm'),
            timeout: commandTimeout,
          );
          await waitForState('session left active directory', (state) {
            return !(_windows(state)
                .any((window) => (window['threadIds'] as List).contains(id)));
          });
          final archive = find.byValueKey('sidebar-archived');
          await driver.tap(archive, timeout: commandTimeout);
          final restore = find.byValueKey('thread-restore-$id');
          await driver.scrollUntilVisible(
            find.byValueKey('sidebar-project-tree'),
            restore,
            dyScroll: -230,
            timeout: commandTimeout,
          );
          await driver.tap(restore, timeout: commandTimeout);
          await waitForState('restored session left archive', (state) {
            return _windows(state)
                    .any((window) => window['archived'] == true) &&
                !(_windows(
                  state,
                ).any((window) => (window['threadIds'] as List).contains(id)));
          });
          await driver.tap(archive, timeout: commandTimeout);
          await observe('animate', {'fraction': '0'});
          for (final id in ids) {
            final row = find.byValueKey('thread-row-$id');
            await driver.waitFor(row, timeout: commandTimeout);
            await driver.tap(row, timeout: commandTimeout);
            await waitForState('selected conversation $id', (state) {
              return state['selectedThread'] == id;
            });
          }
          await driver.waitFor(
            find.byValueKey('context-usage'),
            timeout: commandTimeout,
          );
          await observe('hover', {'target': 'context'});
          await waitForState(
            'context detail open',
            (state) => state['contextOpen'] == true,
          );
          await observe('leave');
          await waitForState(
            'context detail closed',
            (state) => state['contextOpen'] == false,
          );
          await returnToStartPage();
          await observe('hover', {'threadId': ids.first});
          final hovered = await waitForState('hover cost demand', (state) {
            return (state['observationDemands']
                    as Map)['sessionCosts:$sessionId'] ==
                1;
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
            if (cycle % 10 == 0 || cycle == cycles) 'memory': await memory(),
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

Iterable<Map<String, dynamic>> _windows(Map<String, dynamic> state) =>
    (state['windows'] as List).cast<Map<String, dynamic>>();

bool _directoryResource(String owner) =>
    owner == 'thread-directory' ||
    owner == 'thread-metadata' ||
    owner == 'thread-metadata-demand' ||
    owner == 'sidebar-workspace-groups' ||
    owner.startsWith('thread-directory:') ||
    owner.startsWith('costs:') ||
    owner.contains(':${StudioObservation.sessionCosts.exportId}:');

bool _pending(Map<String, int> owners) => owners.keys.any(
  (name) =>
      name.contains('/releaseRequested/') ||
      name.contains('/releaseFailed/') ||
      name.contains('/releaseRetried/'),
);

bool _sameIds(List left, List right) =>
    left.length == right.length &&
    left.indexed.every((entry) => entry.$2 == right[entry.$1]);

bool _sameSet(List left, List right) =>
    left.length == right.length && left.toSet().containsAll(right);

String _resourceSignature(Map<String, dynamic> state) {
  final demands =
      (state['observationDemands'] as Map).entries
          .map((entry) => '${entry.key}:${entry.value}')
          .toList()
        ..sort();
  final windows = (state['windows'] as List).map(jsonEncode).toList()..sort();
  return jsonEncode([
    state['commandObservers'],
    state['selectedThread'],
    state['transientFrameCallbacks'],
    state['mountedRows'],
    state['visibleRows'],
    demands,
    windows,
  ]);
}
