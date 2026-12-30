import 'package:material_ui/material_ui.dart';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/app/theme/studio_semantic_colors.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/features/settings/accounts/accounts_views.dart';
import 'package:anywork/src/features/settings/accounts/state/account_gemini_connection.dart';

import 'account_preview_fixtures.dart';
import 'account_list_preview_data.dart';
import 'account_template_preview_fixtures.dart';

Widget accountPreviewHost(
  Widget Function(ValueChanged<String> record) builder, {
  required Object scenarioIdentity,
  double textScale = 1,
  Locale locale = const Locale('zh'),
}) => _PreviewHost(
  builder: builder,
  scenarioIdentity: scenarioIdentity,
  textScale: textScale,
  locale: locale,
);
Widget accountListPreview(
  AccountListPreviewData value, {
  double textScale = 1,
  Locale locale = const Locale('zh'),
}) => accountPreviewHost(
  (record) => _ListScenario(initial: value, record: record),
  scenarioIdentity: value,
  textScale: textScale,
  locale: locale,
);
Widget accountNativeEditorPreviewHost(
  NativeAccountEditorPresentation value, {
  double textScale = 1,
  String? focusManualModelEditorKey,
  bool focusManualModelId = false,
  ValueChanged<bool>? onSetDefaultOnCreateChanged,
}) => accountPreviewHost(
  (record) => _NativeEditorScenario(
    initial: value,
    record: record,
    focusManualModelEditorKey: focusManualModelEditorKey,
    focusManualModelId: focusManualModelId,
    onSetDefaultOnCreateChanged: onSetDefaultOnCreateChanged,
  ),
  scenarioIdentity: value,
  textScale: textScale,
);
Widget accountAcpEditorPreviewHost(AcpAccountEditorPresentation value) =>
    accountPreviewHost(
      (record) => _AcpEditorScenario(initial: value, record: record),
      scenarioIdentity: value,
    );
Widget accountDetailsPreviewHost(
  AccountDetailsPresentation value, {
  double textScale = 1,
  Locale locale = const Locale('zh'),
}) => accountPreviewHost(
  (record) => AccountDetailsView(
    value: value,
    onBack: () => record('back'),
    onEdit: () => record('edit'),
    onDelete: () => record('delete'),
    onEnabledChanged: (enabled) => record('enabled: $enabled'),
    onSetDefault: () => record('set default'),
    onAddModel: () => record('add manual model'),
    onRefreshUsage: () => record('refresh usage'),
    onBillingChanged: (billing) => record('billing: ${billing.kind.name}'),
    onResetBilling: () => record('reset billing'),
    onSyncModels: () => record('refresh directory'),
    onManageChatGptUsage: () => record('open ChatGPT usage'),
    modelActions: accountPreviewModelActions(record),
    onAcpAction: (action) => record('ACP: ${action.name}'),
    onLoginMethodChanged: (id) => record('login method: $id'),
    onRetry: () => record('retry detail'),
  ),
  scenarioIdentity: value,
  textScale: textScale,
  locale: locale,
);

AccountModelActions accountPreviewModelActions(ValueChanged<String> record) =>
    AccountModelActions(
      onCompactPreset: (key, percent) =>
          record('preset ${key.modelId}: $percent%'),
      onEnabledChanged: (key, enabled) =>
          record('${key.modelId}: enabled $enabled'),
      onConnectionChanged: (key, connection) =>
          record('${key.modelId}: ${connection.name}'),
      onCompactChanged: (key, raw) => record('${key.modelId}: threshold $raw'),
      onAction: (key, action) => record('${key.modelId}: ${action.name}'),
    );

class _PreviewHost extends StatefulWidget {
  const _PreviewHost({
    required this.builder,
    required this.scenarioIdentity,
    required this.textScale,
    required this.locale,
  });
  final Widget Function(ValueChanged<String>) builder;

  /// Immutable fixture value or stable component label, never callback identity.
  final Object scenarioIdentity;
  final double textScale;
  final Locale locale;
  @override
  State<_PreviewHost> createState() => _PreviewHostState();
}

class _PreviewHostState extends State<_PreviewHost> {
  final GlobalKey<ScaffoldMessengerState> _messengerKey =
      GlobalKey<ScaffoldMessengerState>();

  void _record(String action) {
    final messenger = _messengerKey.currentState;
    if (messenger == null) return;
    messenger
      ..hideCurrentSnackBar()
      ..showSnackBar(
        SnackBar(content: Text(action), duration: const Duration(seconds: 2)),
      );
  }

  @override
  void didUpdateWidget(covariant _PreviewHost oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.scenarioIdentity != widget.scenarioIdentity ||
        oldWidget.textScale != widget.textScale ||
        oldWidget.locale != widget.locale) {
      _messengerKey.currentState?.clearSnackBars();
    }
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
    debugShowCheckedModeBanner: false,
    scaffoldMessengerKey: _messengerKey,
    locale: widget.locale,
    theme: pureStudioTheme(locale: widget.locale),
    // Exercise the Previewer's brightness switch without changing Studio's light theme.
    darkTheme: _accountPreviewDarkTheme,
    localizationsDelegates: [
      AppLocalizations.delegate,
      ...GlobalMaterialLocalizations.delegates,
    ],
    supportedLocales: AppLocalizations.supportedLocales,
    builder: (context, child) => MediaQuery(
      data: MediaQuery.of(context)
          .copyWith(textScaler: TextScaler.linear(widget.textScale)),
      // MaterialApp's builder context is below the production Theme. Reset the
      // Previewer's explicit ListTileTheme rather than inheriting its dark tiles.
      child: ListTileTheme(
        data: Theme.of(context).listTileTheme,
        child: child!,
      ),
    ),
    home: Scaffold(
      body: KeyedSubtree(
        key: ValueKey<Object>(widget.scenarioIdentity),
        child: widget.builder(_record),
      ),
    ),
  );
}

class _ListScenario extends StatefulWidget {
  const _ListScenario({required this.initial, required this.record});
  final AccountListPreviewData initial;
  final ValueChanged<String> record;
  @override
  State<_ListScenario> createState() => _ListScenarioState();
}

class _ListScenarioState extends State<_ListScenario> {
  late String _search = widget.initial.search;
  late AccountListCategory _category = widget.initial.category;
  late AccountInspectorSelection _inspectorState = AccountInspectorSelection(
    selected: widget.initial.selected,
    drawerOpen: widget.initial.drawerOpen,
  );
  late bool _disabledExpanded = widget.initial.disabledExpanded;

  @override
  void didUpdateWidget(covariant _ListScenario oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.initial != widget.initial) {
      _search = widget.initial.search;
      _category = widget.initial.category;
      _inspectorState = AccountInspectorSelection(
        selected: widget.initial.selected,
        drawerOpen: widget.initial.drawerOpen,
      );
      _disabledExpanded = widget.initial.disabledExpanded;
    }
  }

  @override
  Widget build(BuildContext context) {
    final query = _search.trim().toLowerCase();
    final rows = widget.initial.rows.where((row) {
      final billing = switch (row.content) {
        NativeAccountRowContent(:final billing) => billing,
        AcpAccountRowContent(:final billing) => billing,
      };
      final matchesCategory =
          _category == AccountListCategory.all ||
          _category.name == billing.name;
      if (!matchesCategory) {
        return false;
      }
      if (query.isEmpty) return true;
      final subtitle = switch (row.content) {
        NativeAccountRowContent(:final accountLabel, :final displayEndpoint) =>
          '${accountLabel ?? ''} ${displayEndpoint ?? ''}',
        AcpAccountRowContent(:final sourceLabel, :final versionLabel) =>
          '${sourceLabel ?? ''} ${versionLabel ?? ''}',
      };
      return row.name.toLowerCase().contains(query) ||
          subtitle.toLowerCase().contains(query);
    }).toList();
    final enabledMembers = [
      for (final row in rows)
        if (row.enabled != false) row.key,
    ];
    final disabledMembers = [
      for (final row in rows)
        if (row.enabled == false) row.key,
    ];
    final members = [...enabledMembers, ...disabledMembers];
    final presentation = widget.initial.presentation.copyWith(
      search: _search,
      category: _category,
      members: members,
      disabledMembers: disabledMembers,
      searchHasNoResults:
          (query.isNotEmpty || _category != AccountListCategory.all) &&
          rows.isEmpty,
    );
    return AccountsListView(
      value: presentation,
      inspectorState: _inspectorState,
      onInspectorStateChanged: (next) {
        if (next == _inspectorState) return;
        setState(() => _inspectorState = next);
      },
      disabledExpanded: _disabledExpanded,
      onDisabledExpandedChanged: (expanded) => setState(() {
        _disabledExpanded = expanded;
        _inspectorState = pruneHiddenSelection(
          _inspectorState,
          visibleAccountMembers(presentation, disabledExpanded: expanded),
        );
      }),
      onSearchChanged: (raw) => setState(() => _search = raw),
      onCategoryChanged: (category) => setState(() => _category = category),
      onAdd: () => widget.record('add account'),
      onRefreshAll: () => widget.record('refresh all'),
      onOpen: (key) => widget.record('open: ${key.kind.name}/${key.id}'),
      onRowAction: (key, action) =>
          widget.record('${key.kind.name}/${key.id}: ${action.name}'),
      onRetry: () => widget.record('retry list'),
      cardBuilder: (context, key, layout, selected, onOpen, onAction) =>
          AccountListItem(
            onEnabledChanged: (enabled) => widget.record('${key.id}: $enabled'),
            value: rows.singleWhere((row) => row.key == key),
            layout: layout,
            selected: selected,
            inTable: true,
            onOpen: onOpen,
            onAction: onAction,
          ),
      inspectorBuilder:
          (context, key, canPrev, canNext, onPrev, onNext, onClose) {
            final acp = widget.initial.acpInspectors[key];
            final chatGptCatalog = widget.initial.chatGptCatalogs[key];
            return AccountsInspectorPanel(
              value: rows.singleWhere((row) => row.key == key),
              acp: acp,
              chatGptCatalog: chatGptCatalog,
              canSelectPrev: canPrev,
              canSelectNext: canNext,
              onPrev: onPrev,
              onNext: onNext,
              onClose: onClose,
              onAction: (action) => widget.record(
                'inspector ${key.kind.name}/${key.id}: ${action.name}',
              ),
              onEnabledChanged: (enabled) =>
                  widget.record('inspector ${key.id}: $enabled'),
              onOpenDetails: () =>
                  widget.record('open details: ${key.kind.name}/${key.id}'),
              onAcpAction: acp == null
                  ? null
                  : (action) =>
                        widget.record('inspector ${key.id}: ${action.name}'),
              onLoginMethodChanged: acp == null
                  ? null
                  : (id) =>
                        widget.record('inspector ${key.id}: login method $id'),
              onRefreshChatGptLogin: chatGptCatalog == null
                  ? null
                  : () => widget.record('inspector ${key.id}: refresh login'),
            );
          },
    );
  }
}

final _accountPreviewDarkTheme = ThemeData.dark(useMaterial3: true).copyWith(
  extensions: [
    for (final extension in pureStudioTheme().extensions.values)
      if (extension is StudioSemanticColors)
        extension.copyWith(
          success: Colors.green.shade200,
          successContainer: Colors.green.shade900,
          warning: Colors.amber.shade200,
          warningContainer: Colors.brown.shade800,
        )
      else
        extension,
  ],
);

class _NativeEditorScenario extends StatefulWidget {
  const _NativeEditorScenario({
    required this.initial,
    required this.record,
    this.focusManualModelEditorKey,
    this.focusManualModelId = false,
    this.onSetDefaultOnCreateChanged,
  });
  final NativeAccountEditorPresentation initial;
  final ValueChanged<String> record;
  final String? focusManualModelEditorKey;
  final bool focusManualModelId;
  final ValueChanged<bool>? onSetDefaultOnCreateChanged;
  @override
  State<_NativeEditorScenario> createState() => _NativeEditorScenarioState();
}

class _NativeEditorScenarioState extends State<_NativeEditorScenario> {
  late NativeAccountEditorPresentation _value = widget.initial;

  @override
  void didUpdateWidget(covariant _NativeEditorScenario oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.initial != widget.initial) {
      _value = widget.initial;
    }
  }

  @override
  Widget build(BuildContext context) => NativeAccountEditorView(
    value: _value,
    onAuthenticationChanged: (method) => setState(() {
      _value = _value.copyWith(authentication: method);
      widget.record('authentication: ${method.name}');
    }),
    onStartChatGptLogin: () => widget.record('start ChatGPT login'),
    onCancelChatGptLogin: () => widget.record('cancel ChatGPT login'),
    onRequestChatGptPlanConsent: () =>
        widget.record('request ChatGPT plan permission'),
    onDiscardChatGptPendingRegistration: () =>
        widget.record('discard ChatGPT registration'),
    onSignOutChatGpt: () => widget.record('sign out of ChatGPT'),
    onFieldChanged: (field, raw) => setState(() {
      _value = switch (field) {
        NativeAccountField.name => _value.copyWith(
          name: _value.name.copyWith(raw: raw),
        ),
        NativeAccountField.endpoint => _value.copyWith(
          endpoint: _value.endpoint.copyWith(raw: raw),
          geminiConnection: projectGeminiConnection(
            protocol: _value.geminiConnection == null ? '' : 'gemini',
            templateId: _value.templateKey.id,
            endpoint: raw,
            canSwitchMode: _value.geminiConnection?.canSwitchMode ?? false,
            supportsModelDiscovery:
                _value.geminiConnection?.supportsModelDiscovery,
            hasBundledCatalog:
                _value.geminiConnection?.hasBundledCatalog ?? false,
          ),
        ),
        NativeAccountField.credential => _value.copyWith(
          credential: _value.credential.copyWith(raw: raw),
        ),
        NativeAccountField.responseIdleTimeout => _value.copyWith(
          responseIdleTimeout: _value.responseIdleTimeout.copyWith(raw: raw),
        ),
      };
    }),
    onTemplateChanged: (key) {
      if (key.kind == AccountKind.native) {
        final target = _value.templates.where((t) => t.key == key).firstOrNull;
        if (target != null && target.content is NativeAccountTemplateContent) {
          final native = target.content as NativeAccountTemplateContent;
          setState(() {
            _value = _value.copyWith(
              templateKey: key,
              name: AccountTextPresentation(
                raw: target.name,
                helper: target.description,
              ),
              endpoint: AccountTextPresentation(raw: native.defaultEndpoint),
              credential: AccountTextPresentation(
                raw: _value.credential.raw,
                helper: AccountTemplatePreviewFixtures.credentialHelper(key.id),
              ),
              isOpenAiTemplate: key.id == 'openai',
              protocolLabel: native.protocolLabel,
              geminiConnection: AccountTemplatePreviewFixtures.geminiConnection(
                key.id,
                creating: _value.canChangeTemplate,
              ),
              billing: AccountBillingPresentation(
                effective: previewPolicy(native.defaultBilling),
                allowedOverrides: AccountPreviewFixtures.billingOverrides,
              ),
              declaredModels: AccountTemplatePreviewFixtures.declaredModels(
                key.id,
              ),
            );
          });
        }
      }
      widget.record('template: ${key.kind.name}/${key.id}');
    },
    onBillingChanged: (billing) =>
        widget.record('billing: ${billing.kind.name}'),
    onResetBilling: () => widget.record('reset billing'),
    onAddModel: () => widget.record('add manual model'),
    onManualModelFieldChanged: (key, field, raw) =>
        widget.record('$key: ${field.name} $raw'),
    onManualModelConnectionChanged: (key, connection) =>
        widget.record('$key: ${connection.name}'),
    onManualModelWireApiChanged: (key, wireApi) =>
        widget.record('$key: ${wireApi.name}'),
    onRemoveManualModel: (key) => widget.record('remove manual: $key'),
    modelActions: accountPreviewModelActions(widget.record),
    onSave: () => widget.record('save (not persisted)'),
    onCancel: () => widget.record('cancel editor'),
    focusManualModelEditorKey: widget.focusManualModelEditorKey,
    focusManualModelId: widget.focusManualModelId,
    onSetDefaultOnCreateChanged: (enabled) {
      setState(() {
        _value = _value.copyWith(setDefaultOnCreate: enabled);
      });
      widget.onSetDefaultOnCreateChanged?.call(enabled);
      widget.record('set default on create: $enabled');
    },
  );
}

class _AcpEditorScenario extends StatefulWidget {
  const _AcpEditorScenario({required this.initial, required this.record});
  final AcpAccountEditorPresentation initial;
  final ValueChanged<String> record;
  @override
  State<_AcpEditorScenario> createState() => _AcpEditorScenarioState();
}

class _AcpEditorScenarioState extends State<_AcpEditorScenario> {
  late AcpAccountEditorPresentation _value = widget.initial;

  @override
  void didUpdateWidget(covariant _AcpEditorScenario oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.initial != widget.initial) {
      _value = widget.initial;
    }
  }

  @override
  Widget build(BuildContext context) => AcpAccountEditorView(
    value: _value,
    templateSelector: _value.accountKey != null
        ? null
        : AccountTemplateSelector(
            templates: AccountPreviewFixtures.templates,
            selected: const AccountTemplateKey(
              kind: AccountKind.acp,
              id: 'command',
            ),
            onSelected: (key) =>
                widget.record('select ${key.kind.name}: ${key.id}'),
          ),
    onNameChanged: (raw) => setState(
      () => _value = _value.copyWith(name: _value.name.copyWith(raw: raw)),
    ),
    onSourceChanged: (source) =>
        setState(() => _value = _value.copyWith(source: source)),
    onCommandChanged: (command) =>
        setState(() => _value = _value.copyWith(command: command)),
    onArgsChanged: (args) =>
        setState(() => _value = _value.copyWith(args: args)),
    onEnvironmentChanged: (entries) =>
        setState(() => _value = _value.copyWith(environment: entries)),
    onEnabledChanged: (enabled) =>
        setState(() => _value = _value.copyWith(enabled: enabled)),
    onAction: (action) => widget.record('ACP: ${action.name}'),
    onLoginMethodChanged: (method) => widget.record('method: $method'),
    onSave: () => widget.record('save ACP (not persisted)'),
    onCancel: () => widget.record('cancel ACP editor'),
  );
}
