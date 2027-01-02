import 'package:anywork/src/domain/models/chat_model_setup.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/studio_client.dart'
    show ResourceStamp, StudioFailure, StudioFailureCode;
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('only observed Native absence is an add-account step', () {
    expect(_resolve(AccountsState()).step, ChatModelSetupStep.loading);
    expect(
      _resolve(
        AccountsState(
          failure: const StudioFailure(
            code: StudioFailureCode.invalidArgument,
            message: 'Account read failed',
            retryable: true,
            correlationId: 'fixture',
          ),
        ),
      ).step,
      ChatModelSetupStep.retry,
    );
    expect(
      _resolve(
        AccountsState(
          stamp: _settings,
          accounts: [
            const AccountSummary(
              identity: AcpAccountIdentity('native'),
              name: 'ACP with the same bare ID',
              isDefault: false,
              acpEnabled: true,
              capabilities: _capabilities,
            ),
          ],
        ),
      ).step,
      ChatModelSetupStep.addAccount,
    );
  });

  test('directory loading and a loaded empty catalog are distinct', () {
    final state = AccountsState(stamp: _settings, accounts: [_account()]);
    expect(_resolve(state).step, ChatModelSetupStep.loading);
    final setup = _resolve(state, directory: _directory(const []));
    expect(setup.step, ChatModelSetupStep.addModel);
    expect(setup.accountId, _id.accountId);
  });

  test(
    'a selected broken account takes precedence over another usable account',
    () {
      final directory = ModelDirectoryState(
        accounts: {
          ..._directory([_textModel]).accounts,
          _otherId: _catalog(_otherId, [_textModel]),
        },
      );
      for (final (account, step) in [
        (_account(enabled: false), ChatModelSetupStep.enableAccount),
        (_account(credentialReady: false), ChatModelSetupStep.addKey),
        (
          _account(credentialReady: false, chatGpt: true),
          ChatModelSetupStep.fixAccount,
        ),
      ]) {
        final setup = _resolve(
          AccountsState(
            stamp: _settings,
            accounts: [
              account,
              _account(id: _otherId),
            ],
          ),
          directory: directory,
          selectedAccount: _id.accountId,
          selectedModel: _textModel.modelId,
        );
        expect(setup.step, step);
        expect(setup.accountId, _id.accountId);
      }
    },
  );

  test(
    'valid, unselected and removed routes are not substituted for one another',
    () {
      final state = AccountsState(stamp: _settings, accounts: [_account()]);
      final directory = _directory([_textModel]);
      expect(
        _resolve(state, directory: directory).step,
        ChatModelSetupStep.chooseModel,
      );
      expect(
        _resolve(
          state,
          directory: directory,
          selectedAccount: 'missing',
          selectedModel: 'former',
        ).step,
        ChatModelSetupStep.reselectModel,
      );
      expect(
        resolveChatModelSetup(
          settingsLoaded: true,
          accounts: state,
          directory: directory,
          accountId: _id.accountId,
          modelId: _textModel.modelId,
        ),
        isNull,
      );
    },
  );
}

ChatModelSetup _resolve(
  AccountsState accounts, {
  ModelDirectoryState? directory,
  String? selectedAccount,
  String? selectedModel,
}) => resolveChatModelSetup(
  settingsLoaded: true,
  accounts: accounts,
  directory: directory ?? ModelDirectoryState(),
  accountId: selectedAccount,
  modelId: selectedModel,
)!;

AccountSummary _account({
  NativeAccountIdentity id = _id,
  bool enabled = true,
  bool credentialReady = true,
  bool chatGpt = false,
}) => AccountSummary(
  identity: id,
  name: 'Native account',
  isDefault: false,
  nativeEnabled: enabled,
  credentialReady: credentialReady,
  chatgptConnection: chatGpt ? ChatGptConnectionState.unregistered : null,
  capabilities: _capabilities,
);

ModelDirectoryState _directory(List<AccountModelView> models) =>
    ModelDirectoryState(accounts: {_id: _catalog(_id, models)});

AccountResource<AccountModelCatalog> _catalog(
  NativeAccountIdentity identity,
  List<AccountModelView> models,
) => AccountResource(
  stamp: const ResourceStamp(
    resourceKey: 'model-catalog',
    ownerEpoch: 'fixture',
    revision: 1,
  ),
  value: AccountModelCatalog(
    identity: identity,
    models: models,
    status: const ModelCatalogStatusView(),
  ),
);

const _id = NativeAccountIdentity('native');
const _otherId = NativeAccountIdentity('other');
const _settings = ResourceStamp(
  resourceKey: 'settings',
  ownerEpoch: 'fixture',
  revision: 1,
);
const _textModel = AccountModelView(
  modelId: 'text-model',
  displayName: 'Text model',
  reasoningEfforts: [],
  typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
);
const _capabilities = AccountCapabilities(
  setDefault: true,
  edit: true,
  remove: true,
  queryUsage: false,
  syncModels: false,
  editModels: true,
  acpAuth: false,
);
