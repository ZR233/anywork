import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

import 'support/accounts_test_runtime.dart';

void main() {
  test('general defaults do not infer an account from available services', () {
    const defaults = GeneralSettingsView();
    expect(defaults.speechInputAccountId, isNull);
    expect(defaults.readAloudAccountId, isNull);
    expect(defaults.readAloudVoice, 'stella');
    expect(defaults.interactionSound, isTrue);
    expect(defaults.keepScreenAwake, isTrue);
    expect(defaults.speechInputOptions, isEmpty);
    expect(defaults.readAloudOptions, isEmpty);

    final offered = defaults.copyWith(
      speechInputOptions: _speechDefaults.speechInputOptions,
      readAloudOptions: _speechDefaults.readAloudOptions,
    );
    expect(offered.speechInputAccountId, isNull);
    expect(offered.readAloudAccountId, isNull);
  });

  test(
    'each speech and attention mutation keeps an independent canonical field',
    () async {
      final transport = _SpeechSettingsTransport();
      final runtime = AccountsTestRuntime(transport);
      addTearDown(runtime.close);
      final client = runtime.client;
      final initial = await transport.readSettingsState();
      runtime.seed(initial);
      client.applyBootstrap(
        StudioBootstrap(
          ownerEpoch: transport.epoch,
          projectDirectory: ProjectDirectoryState(
            values: const [],
            revision: 1,
          ),
          threadDirectory: const ThreadDirectoryPage(rows: [], revision: 1),
          settingsState: initial,
          persistenceState: const PersistenceStateSnapshot.ready(),
        ),
      );

      final input = _speechDefaults.copyWith(speechInputAccountId: 'mic');
      final output = input.copyWith(readAloudAccountId: 'speaker');
      final voice = output.copyWith(readAloudVoice: 'tide');
      final sound = voice.copyWith(interactionSound: false);
      final awake = sound.copyWith(keepScreenAwake: false);
      final inputCleared = awake.copyWith(speechInputAccountId: null);
      final bothCleared = inputCleared.copyWith(readAloudAccountId: null);
      final writes = <(SettingsFieldCommand, GeneralSettingsView, String)>[
        (
          const GeneralSpeechInputAccountCommand('mic'),
          input,
          'speech-input-account',
        ),
        (
          const GeneralReadAloudAccountCommand('speaker'),
          output,
          'read-aloud-account',
        ),
        (const GeneralReadAloudVoiceCommand('tide'), voice, 'read-aloud-voice'),
        (
          const GeneralInteractionSoundCommand(false),
          sound,
          'interaction-sound',
        ),
        (
          const GeneralKeepScreenAwakeCommand(false),
          awake,
          'keep-screen-awake',
        ),
        (
          const GeneralSpeechInputAccountCommand(null),
          inputCleared,
          'speech-input-account',
        ),
        (
          const GeneralReadAloudAccountCommand(null),
          bothCleared,
          'read-aloud-account',
        ),
      ];
      for (final (command, general, field) in writes) {
        transport.next = general;
        final result = await client.settingsCommands.applySettingsField(
          command,
        );
        expect(transport.received, same(command));
        expect(result.general, same(general));
        expect(client.settings.state.canonical!.general, same(general));
        final mutation = client.mutations.latest('settings:general:$field')!;
        expect(mutation.state.value.durable, isTrue);
        expect(mutation.state.value.receipt!.operationId, mutation.id);
      }

      final persisted =
          (await client.settingsCommands.refreshCanonical())!.general;
      expect(persisted.speechInputAccountId, isNull);
      expect(persisted.readAloudAccountId, isNull);
      expect(persisted.readAloudVoice, 'tide');
      expect(persisted.interactionSound, isFalse);
      expect(persisted.keepScreenAwake, isFalse);
      expect(persisted.speechInputOptions.single.accountId, 'mic');
      expect(persisted.readAloudOptions.single.accountId, 'speaker');
      expect(inputCleared.readAloudAccountId, 'speaker');
    },
  );
}

const _speechDefaults = GeneralSettingsView(
  speechInputOptions: [
    SpeechOptionView(accountId: 'mic', accountName: 'Recognition account'),
  ],
  readAloudOptions: [
    SpeechOptionView(accountId: 'speaker', accountName: 'Synthesis account'),
  ],
);

class _SpeechSettingsTransport extends AccountsTestTransport {
  SettingsStateSnapshot _snapshot = SettingsStateSnapshot(
    revision: 1,
    general: _speechDefaults,
  );
  GeneralSettingsView? next;
  SettingsFieldCommand? received;

  @override
  Future<SettingsCommandReply> applySettingsField(
    SettingsFieldCommand command, {
    required OperationId operationId,
  }) async {
    received = command;
    final revision = _snapshot.revision + 1;
    _snapshot = SettingsStateSnapshot(revision: revision, general: next!);
    next = null;
    return accountReply(
      snapshot: _snapshot,
      receipt: StudioCommandReceipt(
        operationId: operationId,
        disposition: CommitDisposition.applied,
        targets: [testStamp('settings', revision, epoch: epoch)],
        effect: EffectPoint.immediate,
        effective: true,
        durable: true,
      ),
    );
  }

  @override
  Future<SettingsStateSnapshot> readSettingsState() async => _snapshot;
}
