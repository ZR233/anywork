import 'package:anywork_client/statistics.dart'
    show BillingPolicy, AccountTariff;
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/accounts/accounts_views.dart';
import 'package:anywork/src/features/settings/accounts/state/account_gemini_connection.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/widgets/account_brand.dart';
import 'package:flutter/services.dart';
import 'package:flutter_svg/flutter_svg.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _templates = <AccountTemplatePresentation>[
  AccountTemplatePresentation(
    key: AccountTemplateKey(kind: AccountKind.native, id: 'vertex-ai'),
    name: 'Vertex AI',
    iconKey: 'vertex',
    description: 'Vertex AI Gemini API.',
    content: AccountTemplateContent.native(
      defaultBilling: AccountBilling.metered,
      protocolLabel: 'Google Gemini',
      defaultEndpoint: 'https://aiplatform.googleapis.com/v1/publishers/google',
      supportsModelDiscovery: false,
      supportsUsageQuery: false,
    ),
  ),
  AccountTemplatePresentation(
    key: AccountTemplateKey(kind: AccountKind.native, id: 'gemini'),
    name: 'AI Studio',
    iconKey: 'gemini',
    description: 'Google AI Studio Gemini API.',
    content: AccountTemplateContent.native(
      defaultBilling: AccountBilling.metered,
      protocolLabel: 'Google Gemini',
      defaultEndpoint: 'https://generativelanguage.googleapis.com/v1beta',
      supportsModelDiscovery: true,
      supportsUsageQuery: false,
    ),
  ),
];

NativeAccountEditorPresentation _editorPresentation({
  required String templateId,
  required String endpoint,
  String protocolLabel = 'gemini',
  bool creating = true,
  List<ManualAccountModelPresentation> manualModels = const [],
}) => NativeAccountEditorPresentation(
  editorId: 'editor-$templateId',
  accountKey: creating
      ? null
      : AccountDisplayKey(kind: AccountKind.native, id: 'acct-$templateId'),
  templateKey: AccountTemplateKey(kind: AccountKind.native, id: templateId),
  templates: _templates,
  name: AccountTextPresentation(
    raw: templateId == 'vertex-ai' ? 'Vertex AI' : 'AI Studio',
    helper: 'suppressed-name-helper',
  ),
  endpoint: AccountTextPresentation(raw: endpoint),
  credential: const AccountTextPresentation(helper: 'suppressed-cred-helper'),
  protocolLabel: protocolLabel,
  geminiConnection: projectGeminiConnection(
    protocol: 'gemini',
    templateId: templateId,
    endpoint: endpoint,
    canSwitchMode: creating,
    supportsModelDiscovery: templateId == 'gemini',
    hasBundledCatalog: templateId == 'vertex-ai',
  ),
  canChangeTemplate: creating,
  hasStoredCredential: !creating,
  credentialRequired: true,
  canSave: true,
  canAddModel: true,
  showSetDefaultOnCreate: creating,
  manualModels: manualModels,
  billing: const AccountBillingPresentation(
    effective: BillingPolicy.metered(AccountTariff.unknown()),
    allowedOverrides: [
      AccountBilling.metered,
      AccountBilling.subscription,
      AccountBilling.noCharge,
    ],
  ),
);

Widget _wrapEditor({
  required NativeAccountEditorPresentation presentation,
  ValueChanged<AccountTemplateKey>? onTemplateChanged,
  void Function(NativeAccountField, String)? onFieldChanged,
  double textScale = 1,
}) => MaterialApp(
  locale: const Locale('zh'),
  theme: pureStudioTheme(locale: const Locale('zh')),
  localizationsDelegates: const [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) => MediaQuery(
    data: MediaQuery.of(context)
        .copyWith(textScaler: TextScaler.linear(textScale)),
    child: child!,
  ),
  home: Scaffold(
    body: NativeAccountEditorView(
      value: presentation,
      onFieldChanged: onFieldChanged ?? (_, _) {},
      onTemplateChanged: onTemplateChanged ?? (_) {},
      onBillingChanged: (_) {},
      onResetBilling: () {},
      onAddModel: () {},
      onManualModelFieldChanged: (_, _, _) {},
      onManualModelConnectionChanged: (_, _) {},
      onManualModelWireApiChanged: (_, _) {},
      onRemoveManualModel: (_) {},
      modelActions: AccountModelActions(
        onCompactPreset: (_, _) {},
        onEnabledChanged: (_, _) {},
        onConnectionChanged: (_, _) {},
        onCompactChanged: (_, _) {},
        onAction: (_, _) {},
      ),
      onSave: () {},
      onCancel: () {},
    ),
  ),
);

void main() {
  WidgetController.hitTestWarningShouldBeFatal = true;

  testWidgets(
    'creating Vertex AI account switches mode and applies region preset',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(960, 1080));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      AccountTemplateKey? switchedTemplate;
      final fieldChanges = <(NativeAccountField, String)>[];

      await tester.pumpWidget(
        _wrapEditor(
          presentation: _editorPresentation(
            templateId: 'vertex-ai',
            endpoint: 'https://aiplatform.googleapis.com/v1/publishers/google',
          ),
          onTemplateChanged: (key) => switchedTemplate = key,
          onFieldChanged: (field, raw) => fieldChanges.add((field, raw)),
        ),
      );
      await tester.pumpAndSettle();

      expect(
        find.byKey(const ValueKey<String>('gemini-access-mode-switcher')),
        findsOneWidget,
      );
      expect(find.text('x-goog-api-key'), findsOneWidget);
      expect(find.text('内置目录'), findsOneWidget);
      expect(find.text('Vertex AI API 密钥'), findsOneWidget);
      expect(find.text('suppressed-name-helper'), findsNothing);
      expect(find.text('suppressed-cred-helper'), findsNothing);

      await tester.tap(find.text('us-central1'));
      await tester.pump();
      expect(fieldChanges, [
        (
          NativeAccountField.endpoint,
          'https://us-central1-aiplatform.googleapis.com/v1/publishers/google',
        ),
      ]);

      await tester.tap(find.text('AI Studio').first);
      await tester.pump();
      expect(
        switchedTemplate,
        const AccountTemplateKey(kind: AccountKind.native, id: 'gemini'),
      );
    },
  );

  testWidgets(
    'endpoint presets support keyboard activation and disable while saving',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(960, 1080));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final changes = <(NativeAccountField, String)>[];
      final presentation = _editorPresentation(
        templateId: 'vertex-ai',
        endpoint: 'https://aiplatform.googleapis.com/v1/publishers/google',
      );
      Widget host({required bool saving}) => _wrapEditor(
        presentation: presentation.copyWith(saving: saving),
        onFieldChanged: (field, raw) => changes.add((field, raw)),
      );
      await tester.pumpWidget(host(saving: false));
      await tester.pumpAndSettle();
      final region = find.text('us-central1');
      await tester.ensureVisible(region);
      Focus.of(tester.element(region)).requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.pumpAndSettle();
      expect(changes, [
        (
          NativeAccountField.endpoint,
          'https://us-central1-aiplatform.googleapis.com/v1/publishers/google',
        ),
      ]);
      await tester.pumpWidget(host(saving: true));
      // Saving deliberately keeps an indeterminate progress indicator active.
      await tester.pump(const Duration(milliseconds: 300));
      final chip = find.ancestor(of: region, matching: find.byType(ChoiceChip));
      expect(tester.widget<ChoiceChip>(chip).onSelected, isNull);
      await tester.tap(region);
      await tester.pump(const Duration(milliseconds: 300));
      expect(changes, hasLength(1));
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'creating Gemini AI Studio account shows online discovery and switches back',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(960, 1080));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      AccountTemplateKey? switchedTemplate;

      await tester.pumpWidget(
        _wrapEditor(
          presentation: _editorPresentation(
            templateId: 'gemini',
            endpoint: 'https://generativelanguage.googleapis.com/v1beta',
          ),
          onTemplateChanged: (key) => switchedTemplate = key,
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('在线目录'), findsOneWidget);
      expect(find.text('Gemini API (v1beta)'), findsOneWidget);
      expect(find.text('Gemini API 密钥'), findsOneWidget);
      expect(find.text('suppressed-name-helper'), findsNothing);
      expect(find.text('suppressed-cred-helper'), findsNothing);

      await tester.tap(find.text('Vertex AI').first);
      await tester.pump();
      expect(
        switchedTemplate,
        const AccountTemplateKey(kind: AccountKind.native, id: 'vertex-ai'),
      );
    },
  );

  testWidgets(
    'editing existing Vertex AI account hides mode switcher and locks manual model wire API',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(960, 1080));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        _wrapEditor(
          presentation: _editorPresentation(
            templateId: 'vertex-ai',
            endpoint: 'https://aiplatform.googleapis.com/v1/publishers/google',
            creating: false,
            manualModels: const [
              ManualAccountModelPresentation(
                editorKey: 'row-1',
                id: AccountTextPresentation(raw: 'gemini-4-neon'),
                name: AccountTextPresentation(raw: 'Gemini 4 Neon'),
                contextWindow: AccountTextPresentation(raw: '1048576'),
                maxOutputTokens: AccountTextPresentation(raw: '65536'),
                wireApi: AccountWireApi.geminiGenerateContent,
                allowedWireApis: [AccountWireApi.geminiGenerateContent],
                connection: AccountConnection.http,
                allowedConnections: [
                  AccountConnection.automatic,
                  AccountConnection.http,
                ],
                canRemove: true,
                canEditId: true,
              ),
            ],
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(
        find.byKey(const ValueKey<String>('gemini-access-mode-switcher')),
        findsNothing,
      );
      expect(find.text('us-central1'), findsOneWidget);
      expect(find.text('Gemini API（generateContent，HTTP）'), findsOneWidget);
      expect(find.text('OpenAI Responses (HTTP)'), findsNothing);
    },
  );

  testWidgets(
    'narrow 400x900 viewport with 1.3 text scale renders Gemini editor without overflow',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(400, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        _wrapEditor(
          presentation: _editorPresentation(
            templateId: 'vertex-ai',
            endpoint: 'https://aiplatform.googleapis.com/v1/publishers/google',
          ),
          textScale: 1.3,
        ),
      );
      await tester.pumpAndSettle();

      expect(tester.takeException(), isNull);
      expect(find.text('Vertex AI'), findsAtLeastNWidgets(1));
    },
  );

  testWidgets('AccountBrandMark loads every logo at its bundled asset key', (
    tester,
  ) async {
    const brands = [
      'openai',
      'deepseek',
      'xai',
      'zhipu',
      'mimo',
      'gemini',
      'vertex',
    ];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Row(
            children: [
              for (final brand in brands)
                AccountBrandMark(iconKey: brand, fallbackName: brand),
              const AccountBrandMark(
                iconKey: 'antigravity',
                fallbackName: 'Antigravity',
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    expect(find.byType(SvgPicture), findsNWidgets(brands.length));
    final manifest = await AssetManifest.loadFromAssetBundle(rootBundle);
    final pictures = tester.widgetList<SvgPicture>(find.byType(SvgPicture));
    for (final picture in pictures) {
      final loader = picture.bytesLoader as SvgAssetLoader;
      final assetKey = loader.packageName == null
          ? loader.assetName
          : 'packages/${loader.packageName}/${loader.assetName}';
      // Widget tests retry a missing self-package asset without its prefix.
      // Production does not, so decoding alone can hide a broken bundle key.
      expect(manifest.listAssets(), contains(assetKey));
      final bytes = await loader.loadBytes(null);
      expect(bytes.lengthInBytes, greaterThan(0));
    }
    final antigravity = find.byType(Image);
    final asset = tester.widget<Image>(antigravity).image as AssetImage;
    expect(
      asset.keyName,
      'packages/anywork/assets/provider-logos/antigravity.png',
    );
    expect(manifest.listAssets(), contains(asset.keyName));
    await tester.runAsync(
      () => precacheImage(asset, tester.element(antigravity)),
    );
    await tester.pumpAndSettle();
    final decoded = find.descendant(
      of: antigravity,
      matching: find.byType(RawImage),
    );
    expect(tester.widget<RawImage>(decoded).image, isNotNull);
  });

  testWidgets(
    'AccountTemplateSelector merges vertex-ai and gemini into a single Gemini entry',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(640, 480));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      const openAiTemplate = AccountTemplatePresentation(
        key: AccountTemplateKey(kind: AccountKind.native, id: 'openai'),
        name: 'OpenAI',
        iconKey: 'openai',
        content: AccountTemplateContent.native(
          defaultBilling: AccountBilling.metered,
          protocolLabel: 'OpenAI',
          defaultEndpoint: 'https://api.openai.com/v1',
          supportsModelDiscovery: true,
          supportsUsageQuery: false,
        ),
      );
      const minimaxTemplates = [
        AccountTemplatePresentation(
          key: AccountTemplateKey(kind: AccountKind.native, id: 'minimax'),
          name: 'MiniMax API',
          content: AccountTemplateContent.native(
            defaultBilling: AccountBilling.metered,
            protocolLabel: 'minimax',
            defaultEndpoint: 'https://api.minimax.io/v1',
            supportsModelDiscovery: true,
            supportsUsageQuery: false,
          ),
        ),
        AccountTemplatePresentation(
          key: AccountTemplateKey(kind: AccountKind.native, id: 'minimax-cn'),
          name: 'MiniMax China API',
          content: AccountTemplateContent.native(
            defaultBilling: AccountBilling.metered,
            protocolLabel: 'minimax',
            defaultEndpoint: 'https://api.minimax.cn/v1',
            supportsModelDiscovery: true,
            supportsUsageQuery: false,
          ),
        ),
        AccountTemplatePresentation(
          key: AccountTemplateKey(
            kind: AccountKind.native,
            id: 'minimax-m-plan',
          ),
          name: 'MiniMax M Plan',
          content: AccountTemplateContent.native(
            defaultBilling: AccountBilling.subscription,
            protocolLabel: 'minimax',
            defaultEndpoint: 'https://api.minimax.io/v1',
            supportsModelDiscovery: true,
            supportsUsageQuery: true,
          ),
        ),
        AccountTemplatePresentation(
          key: AccountTemplateKey(
            kind: AccountKind.native,
            id: 'minimax-cn-m-plan',
          ),
          name: 'MiniMax China M Plan',
          content: AccountTemplateContent.native(
            defaultBilling: AccountBilling.subscription,
            protocolLabel: 'minimax',
            defaultEndpoint: 'https://api.minimax.cn/v1',
            supportsModelDiscovery: true,
            supportsUsageQuery: true,
          ),
        ),
      ];
      AccountTemplateKey? picked;

      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('zh'),
          localizationsDelegates: const [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: AccountTemplateSelector(
              templates: [openAiTemplate, ..._templates, ...minimaxTemplates],
              selected: openAiTemplate.key,
              onSelected: (key) => picked = key,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byType(DropdownMenu<AccountTemplateKey>));
      await tester.pumpAndSettle();

      expect(find.text('Gemini'), findsAtLeastNWidgets(1));
      expect(find.text('Vertex AI'), findsNothing);
      expect(find.text('AI Studio'), findsNothing);
      expect(find.text('MiniMax API'), findsOneWidget);
      expect(find.text('MiniMax China API'), findsOneWidget);
      expect(find.text('MiniMax M Plan'), findsOneWidget);
      expect(find.text('MiniMax China M Plan'), findsOneWidget);
      expect(find.text('MA'), findsOneWidget);
      expect(find.text('MC'), findsNWidgets(2));
      expect(find.text('MM'), findsOneWidget);

      await tester.tap(
        find.byKey(
          ValueKey(AccountViewKeyValues.template('native', 'minimax-cn')),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        picked,
        const AccountTemplateKey(kind: AccountKind.native, id: 'minimax-cn'),
      );
    },
  );

  testWidgets('MiniMax protocol is shown with its readable brand name', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(400, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      _wrapEditor(
        presentation: _editorPresentation(
          templateId: 'minimax',
          endpoint: 'https://api.minimax.io/v1',
          protocolLabel: 'minimax',
        ),
      ),
    );
    await tester.pumpAndSettle();
    final advancedSection = find.byKey(
      const PageStorageKey('native-editor-advanced:editor-minimax'),
    );
    await tester.scrollUntilVisible(
      advancedSection,
      300,
      scrollable: find.byType(Scrollable).first,
    );
    await tester.tap(advancedSection);
    await tester.pumpAndSettle();

    final factValues = tester
        .widgetList<AccountSelectableText>(find.byType(AccountSelectableText))
        .map((widget) => widget.data);
    expect(factValues, ['minimax', 'MiniMax']);
  });

  testWidgets(
    'OpenAI API form places display name and error before credentials and spans timeout full width',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1280, 1400);
      addTearDown(tester.view.reset);
      const openAiTemplate = AccountTemplatePresentation(
        key: AccountTemplateKey(kind: AccountKind.native, id: 'openai'),
        name: 'OpenAI API',
        iconKey: 'openai',
        description: 'OpenAI API.',
        content: AccountTemplateContent.native(
          defaultBilling: AccountBilling.metered,
          protocolLabel: 'OpenAI',
          defaultEndpoint: 'https://api.openai.com/v1',
          supportsModelDiscovery: true,
          supportsUsageQuery: false,
        ),
      );
      final presentation = NativeAccountEditorPresentation(
        editorId: 'editor-openai',
        accountKey: null,
        templateKey: openAiTemplate.key,
        templates: const [openAiTemplate],
        name: const AccountTextPresentation(raw: 'OpenAI'),
        endpoint: const AccountTextPresentation(
          raw: 'https://api.openai.com/v1',
        ),
        credential: const AccountTextPresentation(raw: ''),
        responseIdleTimeout: const AccountTextPresentation(raw: '300'),
        protocolLabel: 'openai',
        canChangeTemplate: true,
        hasStoredCredential: false,
        credentialRequired: true,
        canSave: false,
        canAddModel: true,
        showSetDefaultOnCreate: true,
        showRemoteCompactionPolicy: false,
        error: '显示名不可为空',
        billing: const AccountBillingPresentation(
          effective: BillingPolicy.metered(AccountTariff.unknown()),
          allowedOverrides: [
            AccountBilling.metered,
            AccountBilling.subscription,
            AccountBilling.noCharge,
          ],
        ),
      );
      await tester.pumpWidget(_wrapEditor(presentation: presentation));
      await tester.pumpAndSettle();

      final nameField = find.byKey(
        ValueKey(AccountViewKeyValues.editorField('editor-openai', 'name')),
      );
      final errorText = find.text('显示名不可为空');
      final endpointField = find.byKey(
        ValueKey(AccountViewKeyValues.editorField('editor-openai', 'endpoint')),
      );
      final credentialField = find.byKey(
        ValueKey(
          AccountViewKeyValues.editorField('editor-openai', 'credential'),
        ),
      );
      final timeoutField = find.byKey(
        ValueKey(
          AccountViewKeyValues.editorField(
            'editor-openai',
            'responseIdleTimeout',
          ),
        ),
      );
      final saveButton = find.byKey(const ValueKey('account-save'));

      expect(
        tester.getTopLeft(nameField).dy,
        lessThan(tester.getTopLeft(errorText).dy),
      );
      expect(
        tester.getTopLeft(errorText).dy,
        lessThan(tester.getTopLeft(endpointField).dy),
      );
      expect(
        tester.getTopLeft(endpointField).dy,
        closeTo(tester.getTopLeft(credentialField).dy, 0.5),
      );
      expect(
        tester.getSize(timeoutField).width,
        closeTo(
          tester.getRect(credentialField).right -
              tester.getRect(endpointField).left,
          0.5,
        ),
      );
      expect(
        tester.getTopLeft(timeoutField).dy,
        lessThan(tester.getTopLeft(saveButton).dy),
      );
      final l10n = AppLocalizations.of(
        tester.element(find.byType(NativeAccountEditorView)),
      );
      expect(find.text(l10n.accountsBillingColumn), findsOneWidget);
      expect(find.text(l10n.costCurrentPolicy), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );
}
