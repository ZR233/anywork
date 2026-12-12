import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/models.dart';
import 'package:test/test.dart';

void main() {
  test('new account defaults to automatic policy', () {
    final command = CreateAccountCommand(
      identity: const NativeAccountIdentity('first'),
      name: 'First',
      protocol: 'open_ai',
      baseUrl: 'https://example.invalid/v1',
      secret: const AccountSecretCommand.preserve(),
    );

    expect(command.remoteCompactionPolicy, RemoteCompactionPolicy.auto);
  });

  test('account settings retain independent explicit policies', () {
    AccountSettingsView account(String id, RemoteCompactionPolicy policy) =>
        AccountSettingsView(
          id: id,
          name: id,
          baseUrl: 'https://example.invalid/v1',
          defaultModelId: 'gpt',
          models: const [],
          status: 'ready',
          usageLabel: '',
          remoteCompactionPolicy: policy,
          hasResponsesModels: true,
        );

    final enabled = account('one', RemoteCompactionPolicy.enabled);
    final disabled = account('two', RemoteCompactionPolicy.disabled);

    expect(
      enabled.copyWith(name: 'renamed').remoteCompactionPolicy,
      RemoteCompactionPolicy.enabled,
    );
    expect(disabled.remoteCompactionPolicy, RemoteCompactionPolicy.disabled);
    expect(enabled.hasResponsesModels, isTrue);
  });

  test('explicit Auto remains an intent distinct from keeping a value', () {
    const command = PatchAccountCommand(
      identity: NativeAccountIdentity('account'),
      remoteCompactionPolicy: RemoteCompactionPolicy.auto,
    );

    expect(command.remoteCompactionPolicy, RemoteCompactionPolicy.auto);
  });
}
