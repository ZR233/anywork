import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:anywork_client/studio_client.dart';
import 'package:path/path.dart' as p;

import 'agy_host_arguments.dart';

// An independent SSH observer, not a replacement for Studio's remote executor.
// Only the explicitly provisioned synthetic fixture is read here. Business
// writes/commands must go through the live ACP agent's anywork_ tools.
final class AgyRemoteWorkspace {
  AgyRemoteWorkspace._(this.alias, this.target, this.path);

  final String alias;
  final String target;
  final String path;
  late final String _challenge;

  static AgyRemoteWorkspace? fromEnvironment() {
    final alias = Platform.environment['ANYWORK_AGY_SSH_ALIAS'];
    final target = Platform.environment['ANYWORK_AGY_SSH_TARGET'];
    if (alias == null && target == null) return null;
    if (Platform.environment['ANYWORK_AGY_LIVE'] != '1') {
      throw StateError('Remote acceptance requires ANYWORK_AGY_LIVE=1');
    }
    if (alias == null ||
        alias.trim().isEmpty ||
        target == null ||
        !RegExp(r'^[A-Za-z0-9_.-]+@[A-Za-z0-9_.-]+$').hasMatch(target)) {
      throw StateError(
        'Supply an existing ANYWORK_AGY_SSH_ALIAS and explicit '
        'user@host ANYWORK_AGY_SSH_TARGET',
      );
    }
    final path = Platform.environment['ANYWORK_AGY_PROJECT'];
    if (path == null ||
        !p.posix.isAbsolute(path) ||
        p.posix.normalize(path) != path ||
        !p.posix.basename(path).startsWith('anywork-agy-')) {
      throw StateError(
        'ANYWORK_AGY_PROJECT must name a canonical, dedicated '
        'remote anywork-agy-* fixture, not a local path',
      );
    }
    return AgyRemoteWorkspace._(alias, target, path);
  }

  Future<void> verifyFixture() async {
    final canonical = await _read('pwd -P');
    if (canonical.trim() != path) {
      throw StateError('Remote project path must be canonical');
    }
    if (await _read('cat README.md') !=
        'Disposable ACP live acceptance workspace. No private data.\n') {
      throw StateError('Remote fixture ownership marker differs');
    }
    // This challenge is never sent in the prompt: a successful independent
    // readback cannot be produced solely from the instructions given to agy.
    _challenge = (await _read('cat input-token.txt')).trim();
    if (!RegExp(r'^[a-f0-9]{64}$').hasMatch(_challenge)) {
      throw StateError('Remote fixture needs a fresh synthetic 64-hex token');
    }
    await _read(
      'test ! -e result.txt && test ! -e command-cwd.txt && '
      'test ! -e command-system.txt && test ! -e stdin.proc && '
      'test ! -e cancel.proc && test ! -e shutdown.proc && '
      'test ! -e child-result.txt && git rev-parse --git-dir >/dev/null',
    );
  }

  Future<void> verifyServer(List<SshServer> servers) async {
    final matches = servers.where((server) => server.alias == alias).toList();
    if (matches.length != 1 ||
        '${matches.single.username}@${matches.single.hostName}' != target ||
        matches.single.port != 22) {
      throw StateError(
        'The existing Studio SSH alias must identify the explicit '
        'user@host target on port 22; no SSH configuration is written',
      );
    }
  }

  static const _boundaries =
      'Use only the anywork Host MCP tools in this disposable SSH workspace. '
      'Do not use built-in local tools, direct SSH, credentials, or files '
      'outside the workspace. Discover the Lua tools before submission. '
      'Submit each Program once, using the indicated clientRequestId. '
      'Retain its id and pass the last received cursor to each anywork_wait. '
      'After completion, read that Program with anywork_task op=read, id, '
      'cursor=0. Keep reading only if nextCursor is present. ';

  String promptA(String marker) =>
      '$_boundaries'
      'Submit key $marker-io with the following Lua. The command copies the '
      'unknown fixture challenge, verifies the execution domain, and '
      'checks exactly one write and one EOF on a captured child process.\n'
      '```lua\n'
      '--! timeout_ms=60000\n'
      'local setup = tools.exec({command=[=[cat input-token.txt > result.txt && '
      "printf '%s\\n' '$marker' >> result.txt && "
      'pwd -P > command-cwd.txt && uname -s > command-system.txt]=]})\n'
      'assert(proc.wait(setup).code == 0)\n'
      'local process = tools.exec({interactive=true, '
      'command=[=[${processCommand('stdin')}]=]})\n'
      'local input = [=[$marker-stdin]=] .. string.char(10)\n'
      'assert(proc.write(process, 0, input).writtenBytes == #input)\n'
      'assert(proc.close(process, 0).closed)\n'
      'assert(proc.wait(process).code == 0)\n'
      'return "$marker-io"\n'
      '```\n'
      'Then submit key $marker-cancel with this Lua exactly once.\n'
      '```lua\n'
      '--! wake_ms=1000\n'
      '--! timeout_ms=240000\n'
      'local process = tools.exec({command=[=[${processCommand('cancel')}]=]})\n'
      'return proc.wait(process)\n'
      '```\n'
      'Wait for its task_tick, then cancel that Program id with anywork_task '
      'op=cancel. Continue waiting for its terminal event and read its '
      'original result. Use anywork_task op=get and confirm status=cancelled. '
      'Leave its independent process running for the session-close check. '
      'Do not replay either Program. Reply with $marker.';

  String promptB(String marker, String childProfile) {
    final child =
        '$_boundaries Submit one Lua Program to run a captured command '
        'that copies input-token.txt to child-result.txt and appends '
        '$marker-child plus a newline. Wait and read the original success. '
        'Reply with $marker-child. Do not delegate.';
    return '$_boundaries'
        'Discover list_agent_profiles, spawn_agent, wait_agent and close_agent. '
        'Use the ACP profile $childProfile, with no Native modelSelection. '
        'Submit one Program with key $marker-child and this Lua.\n'
        '```lua\n'
        '--! timeout_ms=180000\n'
        'tools.list_agent_profiles({})\n'
        'local child = tools.spawn_agent({profileId=[=[$childProfile]=], '
        'taskSummary="Verify remote child Program", message=[=[$child]=]})\n'
        'assert(child.messageAccepted)\n'
        'local report = tools.wait_agent({target=child.agentId, timeoutMs=120000})\n'
        'assert(report.target == child.agentId and report.cursor and not report.gap)\n'
        'assert(#report.reports == 1)\n'
        'local completed = report.reports[1]\n'
        'assert(completed.generation and completed.run and completed.completionSequence)\n'
        'local close = tools.close_agent({target=child.agentId})\n'
        'assert(close.target == child.agentId and #close.agents == 1)\n'
        'assert(close.agents[1].agentId == child.agentId and '
        'close.agents[1].executionClosed)\n'
        'return "$marker-child-closed"\n'
        '```\n'
        'Read the successful Program result, then reply with $marker.';
  }

  String promptC(String marker) =>
      '$_boundaries'
      'Submit one Program with key $marker-shutdown and the following Lua.\n'
      '```lua\n'
      '--! wake_ms=1000\n'
      '--! timeout_ms=240000\n'
      'local process = tools.exec({command=[=[${processCommand('shutdown')}]=]})\n'
      'return proc.wait(process)\n'
      '```\n'
      'Use anywork_wait until its task_tick arrives. Leave that Program '
      'running and end this turn immediately with $marker. The desktop '
      'test will close the session and check actual process exit.';

  String processCommand(String kind) => agyProcessCommand(kind);

  Future<Map<String, Object?>> verifyPhaseA(String marker) async {
    if (await _read('cat result.txt') != '$_challenge\n$marker\n') {
      throw StateError('Independent SSH readback did not match file challenge');
    }
    if ((await _read('cat command-cwd.txt')).trim() != path ||
        (await _read('cat command-system.txt')).trim() != 'Linux') {
      throw StateError(
        'Independent SSH readback did not match command location',
      );
    }
    if (await _read('cat stdin-value.txt') != '$marker-stdin\n' ||
        await _read('cat stdin-eof.txt') != 'eof\n') {
      throw StateError('Independent STDIN/EOF readback did not match');
    }
    await observeProcesses();
    final stdin = _knownProcesses['stdin'];
    if (stdin == null) throw StateError('Missing remote stdin identity');
    await _verifyProcess(stdin, running: false);
    final retained = <String, Object?>{};
    for (final name in ['cancel', 'cancel-child']) {
      final identity = _knownProcesses[name];
      if (identity == null) throw StateError('Missing remote $name identity');
      await _verifyProcess(identity, running: true);
      retained[name] = identity.evidence;
    }
    return {
      'remotePath': path,
      'fileChallengeMatched': true,
      'commandCwdMatched': true,
      'commandSystem': 'Linux',
      'stdinValueMatched': true,
      'stdinEofObserved': true,
      'stdinProcessExited': stdin.evidence,
      'independentProcessesRetainedAfterProgramCancellation': retained,
      'observer': 'independent BatchMode/StrictHostKeyChecking SSH readback',
    };
  }

  Future<Map<String, Object?>> verifyPhaseB(String marker) async {
    if (await _read('cat child-result.txt') != '$_challenge\n$marker-child\n') {
      throw StateError('Independent child file challenge did not match');
    }
    return {'remotePath': path, 'childFileChallengeMatched': true};
  }

  final Map<String, LinuxProcessIdentity> _knownProcesses = {};
  final List<Map<String, Object?>> exitEvidence = [];

  Future<Map<String, Object?>> observeProcesses() async {
    final text = await _read(
      'for name in stdin cancel cancel-child shutdown shutdown-child; do '
      'if test -f "\$name.proc"; then printf "%s\\t" "\$name"; '
      'cat "\$name.proc"; fi; done',
    );
    for (final line in const LineSplitter().convert(text)) {
      final separator = line.indexOf('\t');
      if (separator <= 0) throw StateError('Invalid owned process marker');
      final name = line.substring(0, separator);
      final identity = LinuxProcessIdentity.parse(
        line.substring(separator + 1),
      );
      final prior = _knownProcesses[name];
      if (prior != null && !prior.sameProcess(identity)) {
        throw StateError('Owned remote process marker was overwritten: $name');
      }
      _knownProcesses[name] = identity;
    }
    return {
      for (final entry in _knownProcesses.entries)
        entry.key: entry.value.evidence,
    };
  }

  Future<Map<String, Object?>> verifyShutdownStarted() async {
    final observed = await observeProcesses();
    for (final name in ['shutdown', 'shutdown-child']) {
      final identity = _knownProcesses[name];
      if (identity == null) throw StateError('Missing remote $name identity');
      await _verifyProcess(identity, running: true);
    }
    return {'runningBeforeClose': observed};
  }

  Future<List<Map<String, Object?>>> verifyClosedProcesses({
    required bool requireShutdown,
  }) async {
    await observeProcesses();
    if (requireShutdown &&
        (!_knownProcesses.containsKey('shutdown') ||
            !_knownProcesses.containsKey('shutdown-child'))) {
      throw StateError('Missing pre-close remote process identities');
    }
    exitEvidence.clear();
    for (final identity in _knownProcesses.values) {
      exitEvidence.add(await _observeProcess(identity));
    }
    if (exitEvidence.any(
      (row) => row['originalIdentityStillPresent'] == true,
    )) {
      throw StateError(
        'An original owned remote process survived member close',
      );
    }
    return _knownProcesses.values.map((p) => p.evidence).toList();
  }

  Future<void> _verifyProcess(
    LinuxProcessIdentity identity, {
    required bool running,
  }) async {
    final observation = await _observeProcess(identity);
    final same = observation['originalIdentityStillPresent'] == true;
    if (same != running) {
      throw StateError(
        'Remote owned process ${identity.pid} '
        'did not satisfy running=$running',
      );
    }
  }

  Future<Map<String, Object?>> _observeProcess(
    LinuxProcessIdentity identity,
  ) async {
    final observed = await _read(
      'if test -r /proc/${identity.pid}/stat; then '
      'cat /proc/${identity.pid}/stat; fi',
    );
    final same =
        observed.isNotEmpty &&
        identity.sameProcess(LinuxProcessIdentity.parse(observed));
    return {
      'original': identity.evidence,
      'originalIdentityStillPresent': same,
      'current': observed.isEmpty
          ? null
          : LinuxProcessIdentity.parse(observed).evidence,
    };
  }

  Future<String> _read(String command) async {
    final process = await Process.start('ssh', [
      '-T',
      '-x',
      '-a',
      '-o',
      'ClearAllForwardings=yes',
      '-o',
      'BatchMode=yes',
      '-o',
      'StrictHostKeyChecking=yes',
      '-o',
      'ConnectTimeout=5',
      '-o',
      'ConnectionAttempts=1',
      target,
      'cd -- ${_quote(path)} && ($command)',
    ]);
    await process.stdin.close();
    final output = process.stdout.transform(utf8.decoder).join();
    final error = process.stderr.transform(utf8.decoder).join();
    try {
      final status = await process.exitCode.timeout(
        const Duration(seconds: 10),
      );
      final stdout = await output;
      final stderr = await error;
      if (status != 0) {
        throw StateError(
          'Independent SSH fixture check failed ($status): $stderr',
        );
      }
      return stdout;
    } on TimeoutException {
      process.kill(ProcessSignal.sigkill);
      await process.exitCode;
      await Future.wait([output, error]);
      rethrow;
    }
  }
}

String _quote(String value) => "'${value.replaceAll("'", "'\"'\"'")}'";

// /proc stat's command name may contain spaces or parentheses. Fields after
// the last ')' start at field 3; starttime is field 22, not a PID-only identity.
final class LinuxProcessIdentity {
  LinuxProcessIdentity(
    this.pid,
    this.startTime,
    this.parentPid, {
    this.kernelState,
  });
  final int pid;
  final String startTime;
  final int parentPid;
  final String? kernelState;
  String? executable;
  String? lastExecutable;
  String? executableReadStatus;
  final List<Map<String, Object?>> executableReadObservations = [];

  // proc_pid_exe is a procfs link, not a promise that its raw target can be
  // canonicalized as an existing filesystem path (deleted/memfd images).
  // Return liveness only from PID/starttime, never from an exe read failure.
  Future<bool> readExecutable() async {
    Future<LinuxProcessIdentity?> current() async {
      final stat = await _readIfPresent(File('/proc/$pid/stat'));
      return stat == null ? null : LinuxProcessIdentity.parse(stat);
    }

    bool same(LinuxProcessIdentity? value, String stage) {
      if (value != null && sameProcess(value)) return true;
      executableReadStatus = value == null ? 'exited-$stage' : 'reused-$stage';
      executableReadObservations.add({
        'status': executableReadStatus,
        if (value != null) 'observedStartTime': value.startTime,
      });
      return false;
    }

    if (!same(await current(), 'before-read')) return false;
    String? raw;
    FileSystemException? error;
    try {
      raw = await Link('/proc/$pid/exe').target();
    } on FileSystemException catch (failure) {
      error = failure;
      executableReadObservations.add({
        'status': 'exe-read-error',
        'errorType': failure.runtimeType.toString(),
        'osErrorCode': failure.osError?.errorCode,
      });
    }
    if (!same(await current(), 'during-read')) return false;
    if (error != null) {
      executableReadStatus = 'unknown';
      return true;
    }
    executable ??= raw;
    lastExecutable = raw;
    executableReadStatus = 'verified-raw-link';
    return true;
  }

  factory LinuxProcessIdentity.parse(String stat) {
    final end = stat.lastIndexOf(')');
    final separator = stat.indexOf(' ');
    if (end < 0 || separator <= 0 || end <= separator) {
      throw StateError('Invalid owned process stat');
    }
    final fields = stat.substring(end + 1).trim().split(RegExp(r'\s+'));
    final pid = int.parse(stat.substring(0, separator));
    if (pid <= 1 ||
        fields.length < 20 ||
        !RegExp(r'^\d+$').hasMatch(fields[19])) {
      throw StateError('Invalid owned process identity');
    }
    return LinuxProcessIdentity(
      pid,
      fields[19],
      int.parse(fields[1]),
      kernelState: fields[0],
    );
  }

  bool sameProcess(LinuxProcessIdentity other) =>
      pid == other.pid && startTime == other.startTime;

  Map<String, Object?> get evidence => {
    'pid': pid,
    'startTime': startTime,
    'parentPid': parentPid,
    if (kernelState != null) 'kernelState': kernelState,
    if (executable != null) 'executable': executable,
    if (lastExecutable != null) 'lastExecutable': lastExecutable,
    if (executableReadStatus != null)
      'executableReadStatus': executableReadStatus,
    if (executableReadObservations.isNotEmpty)
      'executableReadObservations': executableReadObservations,
  };
}

// Observe only descendants of this integration-test GUI, never all machine
// processes or user command lines. No signal is sent by this observer.
final class AgyLocalProcesses {
  final Map<String, LinuxProcessIdentity> _owned = {};
  final List<Map<String, Object?>> exitEvidence = [];

  /// The ACP executable directly owned by this GUI, qualified by PID/starttime.
  /// Descendant workers belonging to that executable are not extra ACP instances.
  Future<LinuxProcessIdentity> accountInstance(String command) async {
    await capture(command);
    final executable = await File(command).resolveSymbolicLinks();
    final matches = <LinuxProcessIdentity>[];
    for (final identity in _owned.values) {
      if (identity.parentPid == pid &&
          await identity.readExecutable() &&
          identity.lastExecutable == executable) {
        matches.add(identity);
      }
    }
    if (matches.length != 1) {
      throw StateError(
        'Expected one owned ACP account instance, found ${matches.length}',
      );
    }
    return matches.single;
  }

  Future<void> capture(String agyCommand, {bool requireAgy = true}) async {
    if (!Platform.isLinux) {
      throw StateError('Independent /proc acceptance requires Linux host');
    }
    final agyExecutable = await File(agyCommand).resolveSymbolicLinks();
    var sawAgy = false;
    final visited = <int>{};
    Future<void> descendants(int parent) async {
      if (!visited.add(parent)) return;
      // Linux's children file is per thread: Tokio/FRB may spawn from a
      // non-main thread. Inspect only this owned process's task directory.
      final threads = Directory('/proc/$parent/task');
      if (!await threads.exists()) return;
      final ids = <int>{};
      try {
        await for (final thread in threads.list()) {
          final children = File(p.posix.join(thread.path, 'children'));
          final text = await _readIfPresent(children);
          if (text == null || text.trim().isEmpty) continue;
          ids.addAll(text.trim().split(RegExp(r'\s+')).map(int.parse));
        }
      } on FileSystemException {
        if (!await threads.exists()) return;
        rethrow;
      }
      for (final child in ids) {
        final stat = File('/proc/$child/stat');
        final text = await _readIfPresent(stat);
        if (text == null) continue;
        final identity = LinuxProcessIdentity.parse(text);
        if (identity.parentPid != parent) continue;
        // Retain the original identity before touching exe. An unknown exe
        // remains owned and must pass the same final exit check.
        final owned = _owned.putIfAbsent(
          '$child:${identity.startTime}',
          () => identity,
        );
        final alive = await owned.readExecutable();
        sawAgy |=
            alive &&
            owned.executableReadStatus == 'verified-raw-link' &&
            owned.lastExecutable == agyExecutable;
        if (alive) {
          await descendants(child);
        }
      }
    }

    await descendants(pid);
    // Continue an already observed owned lineage even if it was reparented.
    // PID/starttime must still match before visiting its children.
    for (final identity in _owned.values.toList()) {
      final stat = await _readIfPresent(File('/proc/${identity.pid}/stat'));
      if (stat != null &&
          identity.sameProcess(LinuxProcessIdentity.parse(stat))) {
        await descendants(identity.pid);
      }
    }
    if (requireAgy && !sawAgy) {
      throw StateError('No actual owned agy process was observed');
    }
  }

  List<Map<String, Object?>> get evidence =>
      _owned.values.map((p) => p.evidence).toList();

  Future<void> verifyClosed() async {
    exitEvidence.clear();
    for (final identity in _owned.values) {
      final stat = File('/proc/${identity.pid}/stat');
      final text = await _readIfPresent(stat);
      final current = text == null ? null : LinuxProcessIdentity.parse(text);
      var same = current != null && identity.sameProcess(current);
      if (same) {
        same = await current.readExecutable();
      }
      exitEvidence.add({
        'original': identity.evidence,
        'originalIdentityStillPresent': same,
        'current': current?.evidence,
      });
    }
    if (exitEvidence.any(
      (row) => row['originalIdentityStillPresent'] == true,
    )) {
      throw StateError('An original owned local process survived ACP close');
    }
  }
}

Future<String?> _readIfPresent(File file) async {
  try {
    return await file.readAsString();
  } on FileSystemException {
    if (!await file.exists()) return null;
    rethrow;
  }
}
