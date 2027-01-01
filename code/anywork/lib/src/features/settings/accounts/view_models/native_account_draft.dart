import 'package:anywork_client/accounts.dart' hide AccountAuthenticationMethod;
import 'package:anywork_client/accounts.dart'
    as account_domain
    show AccountAuthenticationMethod, RemoteCompactionPolicy;
import 'package:anywork_client/model_directory.dart' show AccountModelView;

import '../state/account_presentations.dart';
import 'account_projection.dart';

/// Private raw editor values. Canonical descriptors/configuration remain in
/// repositories; these values are only user intent plus the frozen save base.
final class NativeAccountDraft {
  const NativeAccountDraft({
    required this.name,
    required this.endpoint,
    required this.credential,
    required this.protocol,
    required this.templateId,
    required this.rows,
    this.billing,
    this.authentication = account_domain.AccountAuthenticationMethod.apiKey,
    this.loginId,
    this.apiEndpoint,
    this.mustEnterApiKey = false,
    this.remoteCompactionPolicy = account_domain.RemoteCompactionPolicy.auto,
    this.hasResponsesModels = false,
    this.responseIdleTimeout = '',
  });
  final String name;
  final String endpoint;
  final String credential;
  final String protocol;
  final String? templateId;
  final List<ManualModelDraft> rows;
  final BillingPolicy? billing;
  final account_domain.AccountAuthenticationMethod authentication;
  final String? loginId;
  final String? apiEndpoint;
  final bool mustEnterApiKey;
  final account_domain.RemoteCompactionPolicy remoteCompactionPolicy;
  final bool hasResponsesModels;
  final String responseIdleTimeout;

  factory NativeAccountDraft.fromDetails(
    NativeAccountDetails details,
    Map<String, AccountConnectionMode> connections,
  ) => NativeAccountDraft(
    name: details.name,
    endpoint: details.baseUrl,
    credential: '',
    protocol: details.protocol,
    templateId: details.templateId,
    authentication: details.authentication,
    remoteCompactionPolicy: details.remoteCompactionPolicy,
    hasResponsesModels: details.hasResponsesModels,
    responseIdleTimeout: details.responseIdleTimeoutSecs?.toString() ?? '',
    apiEndpoint:
        details.authentication ==
            account_domain.AccountAuthenticationMethod.apiKey
        ? details.baseUrl
        : null,
    rows: [
      for (var i = 0; i < details.customModels.length; i++)
        ManualModelDraft.fromCommand(
          details.customModels[i],
          'saved-$i',
          connections[details.customModels[i].modelId],
        ),
    ],
  );
  factory NativeAccountDraft.fromTemplate(AccountTemplateView template) =>
      NativeAccountDraft(
        name: template.displayName,
        endpoint: template.baseUrl,
        credential: '',
        protocol: template.protocol,
        templateId: template.id,
        rows: const [],
        apiEndpoint: template.baseUrl,
      );

  NativeAccountDraft withName(String value) => NativeAccountDraft(
    name: value,
    endpoint: endpoint,
    credential: credential,
    protocol: protocol,
    templateId: templateId,
    rows: rows,
    billing: billing,
    authentication: authentication,
    loginId: loginId,
    apiEndpoint: apiEndpoint,
    mustEnterApiKey: mustEnterApiKey,
    remoteCompactionPolicy: remoteCompactionPolicy,
    hasResponsesModels: hasResponsesModels,
    responseIdleTimeout: responseIdleTimeout,
  );

  NativeAccountDraft field(NativeAccountField field, String raw) =>
      NativeAccountDraft(
        name: field == NativeAccountField.name ? raw : name,
        endpoint: field == NativeAccountField.endpoint ? raw : endpoint,
        credential: field == NativeAccountField.credential ? raw : credential,
        protocol: protocol,
        templateId: templateId,
        rows: rows,
        billing: billing,
        responseIdleTimeout: field == NativeAccountField.responseIdleTimeout
            ? raw
            : responseIdleTimeout,
        remoteCompactionPolicy: remoteCompactionPolicy,
        hasResponsesModels: hasResponsesModels,
        authentication: authentication,
        loginId: loginId,
        mustEnterApiKey:
            field == NativeAccountField.credential && raw.trim().isNotEmpty
            ? false
            : mustEnterApiKey,
        apiEndpoint:
            field == NativeAccountField.endpoint &&
                authentication ==
                    account_domain.AccountAuthenticationMethod.apiKey
            ? raw
            : apiEndpoint,
      );
  NativeAccountDraft withAuthentication(
    account_domain.AccountAuthenticationMethod value, {
    String? loginId,
    String? defaultApiEndpoint,
  }) => NativeAccountDraft(
    name: name,
    endpoint: value == account_domain.AccountAuthenticationMethod.chatGpt
        ? defaultApiEndpoint ?? endpoint
        : authentication == account_domain.AccountAuthenticationMethod.chatGpt
        ? apiEndpoint ?? defaultApiEndpoint ?? ''
        : endpoint,
    credential:
        value == account_domain.AccountAuthenticationMethod.chatGpt ||
            authentication == account_domain.AccountAuthenticationMethod.chatGpt
        ? ''
        : credential,
    protocol: protocol,
    templateId: templateId,
    rows: rows,
    billing: billing,
    remoteCompactionPolicy: remoteCompactionPolicy,
    hasResponsesModels: hasResponsesModels,
    responseIdleTimeout: responseIdleTimeout,
    authentication: value,
    loginId: loginId,
    mustEnterApiKey: mustEnterApiKey || authentication != value,
    apiEndpoint: value == account_domain.AccountAuthenticationMethod.chatGpt
        ? authentication == account_domain.AccountAuthenticationMethod.apiKey
              ? endpoint
              : apiEndpoint
        : apiEndpoint,
  );
  NativeAccountDraft withRows(List<ManualModelDraft> value) =>
      NativeAccountDraft(
        name: name,
        endpoint: endpoint,
        credential: credential,
        protocol: protocol,
        templateId: templateId,
        rows: List.unmodifiable(value),
        billing: billing,
        authentication: authentication,
        loginId: loginId,
        apiEndpoint: apiEndpoint,
        mustEnterApiKey: mustEnterApiKey,
        remoteCompactionPolicy: remoteCompactionPolicy,
        hasResponsesModels: hasResponsesModels,
        responseIdleTimeout: responseIdleTimeout,
      );
  NativeAccountDraft withBilling(BillingPolicy? value) => NativeAccountDraft(
    name: name,
    endpoint: endpoint,
    credential: credential,
    protocol: protocol,
    templateId: templateId,
    rows: rows,
    billing: value,
    authentication: authentication,
    loginId: loginId,
    apiEndpoint: apiEndpoint,
    mustEnterApiKey: mustEnterApiKey,
    remoteCompactionPolicy: remoteCompactionPolicy,
    hasResponsesModels: hasResponsesModels,
    responseIdleTimeout: responseIdleTimeout,
  );

  NativeAccountDraft withRemoteCompactionPolicy(
    account_domain.RemoteCompactionPolicy value,
  ) => NativeAccountDraft(
    name: name,
    endpoint: endpoint,
    credential: credential,
    protocol: protocol,
    templateId: templateId,
    rows: rows,
    billing: billing,
    authentication: authentication,
    loginId: loginId,
    apiEndpoint: apiEndpoint,
    mustEnterApiKey: mustEnterApiKey,
    remoteCompactionPolicy: value,
    hasResponsesModels: hasResponsesModels,
    responseIdleTimeout: responseIdleTimeout,
  );

  bool sameFields(NativeAccountDraft other) =>
      name == other.name &&
      endpoint == other.endpoint &&
      credential == other.credential &&
      protocol == other.protocol &&
      templateId == other.templateId &&
      sameModels(other) &&
      sameConnections(other) &&
      billing == other.billing &&
      authentication == other.authentication &&
      loginId == other.loginId &&
      apiEndpoint == other.apiEndpoint &&
      mustEnterApiKey == other.mustEnterApiKey &&
      remoteCompactionPolicy == other.remoteCompactionPolicy &&
      responseIdleTimeout == other.responseIdleTimeout;

  bool sameModels(NativeAccountDraft other) =>
      rows.length == other.rows.length &&
      List.generate(
        rows.length,
        (i) => rows[i].sameDeclaration(other.rows[i]),
      ).every((value) => value);
  bool sameConnections(NativeAccountDraft other) =>
      rows.length == other.rows.length &&
      List.generate(
        rows.length,
        (i) =>
            rows[i].id == other.rows[i].id &&
            rows[i].connection == other.rows[i].connection,
      ).every((value) => value);

  int? get _timeoutSeconds =>
      int.tryParse(responseIdleTimeout.trim(), radix: 10);

  String? validateResponseIdleTimeout(AccountStrings strings) {
    final raw = responseIdleTimeout.trim();
    if (raw.isEmpty) return null;
    final seconds = _timeoutSeconds;
    if (!RegExp(r'^[0-9]+$').hasMatch(raw) ||
        seconds == null ||
        seconds < 15 ||
        seconds > 3600) {
      return strings['responseIdleTimeoutRange'];
    }
    return null;
  }

  String? validate(AccountStrings strings) {
    if (validateResponseIdleTimeout(strings) case final error?) return error;
    if (name.trim().isEmpty ||
        endpoint.trim().isEmpty ||
        protocol.trim().isEmpty) {
      return strings['required'];
    }
    final ids = <String>{};
    for (final row in rows) {
      if (row.validate(strings) case final error?) return error;
      if (!ids.add(row.id.trim())) return strings['duplicateModel'];
    }
    return null;
  }

  List<AccountModelCommand> get commands => [
    for (final row in rows) row.command,
  ];
  CreateAccountCommand create(
    NativeAccountIdentity identity, {
    required String editorId,
  }) => CreateAccountCommand(
    identity: identity,
    authentication:
        authentication == account_domain.AccountAuthenticationMethod.apiKey
        ? const AccountAuthenticationIntent.apiKey()
        : AccountAuthenticationIntent.chatGpt(
            loginId: _requiredLoginId,
            editorId: editorId,
          ),
    name: name.trim(),
    protocol: protocol.trim(),
    templateId: templateId,
    baseUrl: endpoint.trim(),
    secret: credential.trim().isEmpty
        ? const AccountSecretCommand.preserve()
        : AccountSecretCommand.replace(credential.trim()),
    initialBillingPolicy: billing,
    responseIdleTimeoutSecs: _timeoutSeconds,
    remoteCompactionPolicy: remoteCompactionPolicy,
    customModels: commands,
    modelConnectionModes: [
      for (final row in rows)
        if (row.connection != AccountConnection.automatic)
          AccountModelConnectionCommand(
            modelId: row.id.trim(),
            connectionMode: row.connection == AccountConnection.webSocket
                ? 'web_socket'
                : 'http',
          ),
    ],
  );
  PatchAccountCommand patch(
    NativeAccountIdentity identity,
    NativeAccountDraft baseline, {
    required String editorId,
  }) => PatchAccountCommand(
    identity: identity,
    authentication: authentication == baseline.authentication && loginId == null
        ? const AccountAuthenticationIntent.keep()
        : authentication == account_domain.AccountAuthenticationMethod.apiKey
        ? const AccountAuthenticationIntent.apiKey()
        : AccountAuthenticationIntent.chatGpt(
            loginId: _requiredLoginId,
            editorId: editorId,
          ),
    name: name == baseline.name
        ? const AccountTextPatch.keep()
        : AccountTextPatch.set(name.trim()),
    baseUrl:
        authentication == account_domain.AccountAuthenticationMethod.chatGpt ||
            endpoint == baseline.endpoint
        ? const AccountTextPatch.keep()
        : AccountTextPatch.set(endpoint.trim()),
    protocol: protocol == baseline.protocol
        ? const AccountTextPatch.keep()
        : AccountTextPatch.set(protocol.trim()),
    templateId: templateId == baseline.templateId
        ? const AccountTextPatch.keep()
        : templateId == null
        ? const AccountTextPatch.restore()
        : AccountTextPatch.set(templateId!),
    secret: credential.trim().isEmpty || credential == baseline.credential
        ? const AccountSecretCommand.preserve()
        : AccountSecretCommand.replace(credential.trim()),
    customModels: sameModels(baseline)
        ? const AccountModelsPatch.keep()
        : AccountModelsPatch.set(commands),
    responseIdleTimeoutSecs: _timeoutSeconds == baseline._timeoutSeconds
        ? const ResponseIdleTimeoutPatch.keep()
        : switch (_timeoutSeconds) {
            final value? => ResponseIdleTimeoutPatch.set(value),
            null => const ResponseIdleTimeoutPatch.restore(),
          },
    remoteCompactionPolicy:
        remoteCompactionPolicy == baseline.remoteCompactionPolicy
        ? null
        : remoteCompactionPolicy,
  );

  String get _requiredLoginId =>
      loginId ??
      (throw StateError('ChatGPT account save requires a successful login'));
}

final class ManualModelDraft {
  const ManualModelDraft({
    required this.editorKey,
    this.id = '',
    this.name = '',
    this.context = '',
    this.output = '',
    this.wireApi = AccountWireApi.chatCompletions,
    this.connection = AccountConnection.automatic,
    this.savedId,
  });
  factory ManualModelDraft.fromCommand(
    AccountModelCommand model,
    String editorKey,
    AccountConnectionMode? connection,
  ) => ManualModelDraft(
    editorKey: editorKey,
    id: model.modelId,
    name: model.displayName,
    context: model.contextWindow?.toString() ?? '',
    output: model.maxOutputTokens?.toString() ?? '',
    wireApi: switch (model.wireApi) {
      'responses' => AccountWireApi.responses,
      'gemini_generate_content' => AccountWireApi.geminiGenerateContent,
      _ => AccountWireApi.chatCompletions,
    },
    connection: switch (connection) {
      null => AccountConnection.automatic,
      AccountConnectionMode.http => AccountConnection.http,
      AccountConnectionMode.webSocket => AccountConnection.webSocket,
    },
    savedId: model.modelId,
  );
  final String editorKey;
  final String id;
  final String name;
  final String context;
  final String output;
  final AccountWireApi wireApi;
  final AccountConnection connection;
  final String? savedId;
  ManualModelDraft saved({String? key}) => ManualModelDraft(
    editorKey: key ?? editorKey,
    id: id,
    name: name,
    context: context,
    output: output,
    wireApi: wireApi,
    connection: connection,
    savedId: id.trim(),
  );
  ManualModelDraft change({
    ManualModelField? field,
    String? raw,
    AccountWireApi? api,
    AccountConnection? mode,
  }) => ManualModelDraft(
    editorKey: editorKey,
    id: field == ManualModelField.id && savedId == null ? raw! : id,
    name: field == ManualModelField.name ? raw! : name,
    context: field == ManualModelField.contextWindow ? raw! : context,
    output: field == ManualModelField.maxOutputTokens ? raw! : output,
    wireApi: api ?? wireApi,
    connection: mode ?? connection,
    savedId: savedId,
  );
  bool sameDeclaration(ManualModelDraft other) =>
      id == other.id &&
      name == other.name &&
      context == other.context &&
      output == other.output &&
      wireApi == other.wireApi;
  String? validate(AccountStrings strings) {
    if (id.trim().isEmpty) return strings['required'];
    if (savedId == null && connection == AccountConnection.webSocket) {
      return strings['connectionUnsupported'];
    }
    if ((context.isNotEmpty && positiveAccountInteger(context) == null) ||
        (output.isNotEmpty && positiveAccountInteger(output) == null)) {
      return strings['positiveInteger'];
    }
    final window = positiveAccountInteger(context);
    final maxOutput = positiveAccountInteger(output);
    if (window != null && maxOutput != null && maxOutput > window) {
      return strings['outputBudget'];
    }
    return null;
  }

  AccountModelCommand get command => AccountModelCommand(
    modelId: id.trim(),
    displayName: name.trim(),
    wireApi: switch (wireApi) {
      AccountWireApi.chatCompletions => 'chat_completions',
      AccountWireApi.responses => 'responses',
      AccountWireApi.geminiGenerateContent => 'gemini_generate_content',
    },
    contextWindow: positiveAccountInteger(context),
    maxOutputTokens: positiveAccountInteger(output),
  );
  ManualAccountModelPresentation presentation(
    AccountStrings strings,
    AccountModelView? descriptor, {
    String? accountProtocol,
  }) {
    final isGeminiProtocol = accountProtocol == 'gemini';
    return ManualAccountModelPresentation(
      editorKey: editorKey,
      id: AccountTextPresentation(
        raw: id,
        error: id.trim().isEmpty ? strings['required'] : null,
      ),
      name: AccountTextPresentation(raw: name),
      contextWindow: AccountTextPresentation(
        raw: context,
        error: context.isNotEmpty && positiveAccountInteger(context) == null
            ? strings['positiveInteger']
            : null,
      ),
      maxOutputTokens: AccountTextPresentation(
        raw: output,
        error: output.isNotEmpty && positiveAccountInteger(output) == null
            ? strings['positiveInteger']
            : null,
      ),
      wireApi: wireApi,
      allowedWireApis: isGeminiProtocol
          ? const [AccountWireApi.geminiGenerateContent]
          : const [AccountWireApi.chatCompletions, AccountWireApi.responses],
      connection: connection,
      allowedConnections: isGeminiProtocol
          ? const [AccountConnection.automatic, AccountConnection.http]
          : [
              AccountConnection.automatic,
              if (savedId == null ||
                  descriptor?.supportedConnectionModes.contains('http') == true)
                AccountConnection.http,
              if (savedId != null &&
                  descriptor?.supportedConnectionModes.contains('web_socket') ==
                      true)
                AccountConnection.webSocket,
            ],
      canRemove: true,
      canEditId: savedId == null,
      error: validate(strings),
    );
  }
}
