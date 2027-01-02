import 'dart:async';

import 'package:anywork/src/app/desktop_attention.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'the first cut, reconnect, replay and completion do not alert',
    () async {
      final probe = _Probe();
      final attention = probe.attention;
      attention.accept(_cut(5, 4, true), initial: true);
      await _flush();
      expect(probe.wake, [true]);
      expect(probe.alerts, 0);

      attention.accept(_cut(6, 4, true), initial: false); // ordinary model wait
      attention.accept(_cut(7, 4, false), initial: false); // completed
      await _flush();
      expect(probe.wake, [true, false]);
      expect(probe.alerts, 0);

      attention.accept(
        _cut(8, 5, false),
        initial: false,
      ); // only waiting on user
      attention.accept(_cut(8, 5, false), initial: false); // repeat
      attention.accept(_cut(7, 4, true), initial: false); // stale
      await _flush();
      expect(probe.alerts, 1);
      expect(probe.wake, [true, false]);

      attention.disconnect();
      attention.accept(_cut(7, 4, true), initial: true); // old replay
      await _flush();
      expect(probe.wake, [true, false]);
      attention.accept(
        _cut(11, 7, false),
        initial: true,
      ); // same-owner reattach
      attention.accept(
        _cut(1, 1, false, epoch: 'replacement'),
        initial: false,
      ); // different owner
      await _flush();
      expect(probe.alerts, 1);

      attention.accept(
        _cut(2, 3, false, epoch: 'replacement'),
        initial: false,
      ); // two pending admissions coalesced through the pull
      await _flush();
      expect(probe.alerts, 3);
      await attention.close();
    },
  );

  test(
    'settings apply to current work and disabled alerts are never queued',
    () async {
      final probe = _Probe();
      final attention = probe.attention;
      attention.accept(_cut(0, 0, true), initial: true);
      await _flush();
      attention.updateSettings(
        const GeneralSettingsView(
          interactionSound: false,
          keepScreenAwake: false,
        ),
      );
      attention.accept(_cut(1, 1, true), initial: false);
      await _flush();
      expect(probe.wake, [true, false]);
      expect(probe.alerts, 0);

      attention.updateSettings(const GeneralSettingsView());
      await _flush();
      expect(probe.wake, [true, false, true]);
      expect(probe.alerts, 0);
      attention.accept(_cut(2, 2, true), initial: false);
      await _flush();
      expect(probe.alerts, 1);
      await attention.close();
      expect(probe.wake, [true, false, true, false]);
    },
  );

  test('exit serializes confirmed release after in-flight acquire', () async {
    final acquiring = Completer<void>();
    final probe = _Probe(
      onWake: (enabled) async {
        if (enabled) await acquiring.future;
      },
    );
    final attention = probe.attention;
    attention.accept(_cut(1, 0, true), initial: true);
    await _flush();
    expect(probe.wake, [true]);
    attention.updateSettings(const GeneralSettingsView(keepScreenAwake: false));
    attention.updateSettings(const GeneralSettingsView());
    final closed = attention.close();
    attention.accept(_cut(2, 1, true), initial: false);
    await _flush();
    expect(probe.wake, [true]);
    expect(probe.alerts, 0);
    acquiring.complete();
    await closed;
    expect(probe.wake, [true, false]);
  });

  test(
    'turning off sound drops a coalesced backlog without delaying wake',
    () async {
      final playing = Completer<void>();
      final probe = _Probe(onAlert: () => playing.future);
      final attention = probe.attention;
      attention.accept(_cut(0, 0, false), initial: true);
      attention.accept(_cut(1, 3, true), initial: false);
      await _flush();
      expect(probe.alerts, 1);
      expect(probe.wake, [true]);
      attention.updateSettings(
        const GeneralSettingsView(interactionSound: false),
      );
      attention.updateSettings(const GeneralSettingsView());
      playing.complete();
      await _flush();
      expect(probe.alerts, 1);
      await attention.close();
    },
  );
}

ThreadDirectoryFrame _cut(
  int revision,
  int mark,
  bool hasWork, {
  String epoch = 'owner',
}) => ThreadDirectoryFrame(
  query: const DirectoryQuery.desktopActivity(),
  window: DirectoryWindow(limit: 1),
  stamp: ResourceStamp(
    resourceKey: 'desktop-activity',
    ownerEpoch: epoch,
    revision: revision,
  ),
  threadIds: const [],
  desktopActivity: DesktopActivity(
    hasWork: hasWork,
    interactionWatermark: mark,
  ),
);

Future<void> _flush() => Future<void>.delayed(Duration.zero);

final class _Probe {
  _Probe({this.onWake, this.onAlert});

  final Future<void> Function(bool enabled)? onWake;
  final Future<void> Function()? onAlert;
  final List<bool> wake = [];
  int alerts = 0;

  late final attention = DesktopAttentionController(
    playAlert: () async {
      alerts += 1;
      await onAlert?.call();
    },
    setWakelock: (enabled) async {
      wake.add(enabled);
      await onWake?.call(enabled);
    },
    onError: (stage, error, stack) => fail('$stage: $error\n$stack'),
  );
}
