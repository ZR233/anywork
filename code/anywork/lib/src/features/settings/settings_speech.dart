import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/settings_store.dart';
import 'accounts/account_setup.dart';
import 'settings_common.dart';

enum SpeechSettingsTarget {
  speechInput,
  readAloud;

  SettingsFieldCommand _command(String? id) => switch (this) {
    SpeechSettingsTarget.speechInput => GeneralSpeechInputAccountCommand(id),
    SpeechSettingsTarget.readAloud => GeneralReadAloudAccountCommand(id),
  };
}

/// The conversation stays mounted. Dismiss this dialog before opening the
/// account editor, then return here only after the user saves an account.
Future<void> showSpeechModelSetup(
  BuildContext context,
  SpeechSettingsTarget target,
) async {
  final origin = ModalRoute.of(context);
  if (origin?.isCurrent == false) return;
  var refresh = false;
  while (context.mounted && (origin?.isCurrent ?? true)) {
    final navigator = Navigator.of(context);
    if (!navigator.mounted) return;
    final route = DialogRoute<_SpeechRecovery>(
      context: context,
      themes: InheritedTheme.capture(from: context, to: navigator.context),
      builder: (_) => _SpeechSetupDialog(target: target, refresh: refresh),
    );
    final recovery = await navigator.push(route);
    await route.completed;
    if (recovery == null || !context.mounted || origin?.isCurrent == false) {
      return;
    }
    final savedId = await recovery.open(context);
    if (savedId == null) return;
    if (!context.mounted || origin?.isCurrent == false) return;
    ProviderScope.containerOf(
      context,
      listen: false,
    ).invalidate(_speechSetupSnapshotProvider);
    refresh = true;
  }
}

class SpeechSettingsPanel extends ConsumerStatefulWidget {
  const SpeechSettingsPanel({
    super.key,
    required this.settings,
    required this.onCommand,
  });

  final GeneralSettingsView settings;
  final Future<void> Function(SettingsFieldCommand) onCommand;

  @override
  ConsumerState<SpeechSettingsPanel> createState() =>
      _SpeechSettingsPanelState();
}

class _SpeechSettingsPanelState extends ConsumerState<SpeechSettingsPanel> {
  final _busy = <Object>{};
  final _failures = <Object, (SettingsFieldCommand, String)>{};
  bool _editingAccount = false;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final input = _SpeechSelection(
      SpeechSettingsTarget.speechInput,
      widget.settings,
    );
    final output = _SpeechSelection(
      SpeechSettingsTarget.readAloud,
      widget.settings,
    );
    final needsRecovery = input.options.isEmpty || output.options.isEmpty;
    final snapshot = needsRecovery
        ? ref.watch(_speechSetupSnapshotProvider)
        : null;
    final sharedRecovery = input.options.isEmpty && output.options.isEmpty;
    return SettingsSectionPanel(
      title: l10n.settingsSpeechGroup,
      children: [
        SettingsGroup(
          children: [
            ..._serviceRows(input, sharedRecovery ? null : snapshot),
            ..._serviceRows(output, sharedRecovery ? null : snapshot),
            if (sharedRecovery)
              _recoveryRow(
                snapshot!,
                preferredIds: [input.selectedId, output.selectedId],
              ),
            _voiceRow(),
            ..._failureRows(_voiceKey),
          ],
        ),
        const _SpeechBillingNotice(),
      ],
    );
  }

  List<Widget> _serviceRows(
    _SpeechSelection service,
    AsyncValue<SettingsStateSnapshot>? recovery,
  ) {
    if (service.options.isEmpty && !service.hasSelection && recovery == null) {
      return const [];
    }
    final Widget row;
    if (service.options.isEmpty && !service.hasSelection) {
      row = _recoveryRow(recovery!, label: service.label(context));
    } else {
      final saving = _busy.contains(service.target);
      final enabled = !saving && !_editingAccount;
      row = PopupMenuButton<Object>(
        enabled: enabled,
        tooltip: service.label(context),
        requestFocus: true,
        onSelected: (value) => _save(
          service.target,
          service.target._command(
            value == _SpeechAction.clear ? null : value as String,
          ),
        ),
        itemBuilder: (context) => [
          for (final option in service.options)
            _choice(
              option.accountId,
              service.optionLabel(context, option),
              selected: option.accountId == service.selectedId,
            ),
          if (service.hasSelection)
            _choice(_SpeechAction.clear, context.l10n.setupClear),
        ],
        child: _SpeechRow(
          label: service.label(context),
          value: saving ? context.l10n.setupLoading : service.status(context),
          showChevron: enabled,
        ),
      );
    }
    return [
      row,
      if (service.options.isEmpty && service.hasSelection && recovery != null)
        _recoveryRow(recovery, preferredIds: [service.selectedId]),
      ..._failureRows(service.target),
    ];
  }

  Widget _recoveryRow(
    AsyncValue<SettingsStateSnapshot> snapshot, {
    String? label,
    List<String?> preferredIds = const [],
  }) {
    return switch (snapshot) {
      AsyncData(:final value) when !snapshot.isLoading => _recoveryAction(
        _speechRecoveries(value.accounts, preferredIds),
        label,
      ),
      AsyncError() when !snapshot.isLoading => _SpeechRow(
        label: label ?? context.l10n.settingsStateUnavailable,
        value: context.l10n.setupRetry,
        onTap: _reload,
      ),
      _ => _SpeechRow(
        label: label ?? context.l10n.setupLoading,
        value: label == null ? null : context.l10n.setupLoading,
      ),
    };
  }

  Widget _recoveryAction(List<_SpeechRecovery> recoveries, String? label) {
    final first = recoveries.first;
    final action = first.label(context);
    if (recoveries.length == 1) {
      return _SpeechRow(
        label: label ?? action,
        value: label == null ? first.account?.name : first.description(context),
        showChevron: !_editingAccount,
        onTap: _editingAccount ? null : () => _openAccount(first),
      );
    }
    return PopupMenuButton<_SpeechRecovery>(
      enabled: !_editingAccount,
      tooltip: context.l10n.setupFixAccount,
      requestFocus: true,
      onSelected: _openAccount,
      itemBuilder: (context) => [
        for (final recovery in recoveries)
          _choice(recovery, recovery.description(context)),
      ],
      child: _SpeechRow(
        label: label ?? context.l10n.setupFixAccount,
        value: label == null ? null : context.l10n.setupFixAccount,
        showChevron: !_editingAccount,
      ),
    );
  }

  Widget _voiceRow() {
    final l10n = context.l10n;
    final selected = widget.settings.readAloudVoice;
    final saving = _busy.contains(_voiceKey);
    final voices = {
      'stella': l10n.settingsReadAloudVoiceStella,
      'tide': l10n.settingsReadAloudVoiceTide,
    };
    return PopupMenuButton<String>(
      enabled: !saving,
      tooltip: l10n.settingsReadAloudVoice,
      requestFocus: true,
      onSelected: (value) =>
          _save(_voiceKey, GeneralReadAloudVoiceCommand(value)),
      itemBuilder: (context) => [
        for (final voice in voices.entries)
          _choice(voice.key, voice.value, selected: voice.key == selected),
      ],
      child: _SpeechRow(
        label: l10n.settingsReadAloudVoice,
        value: saving ? l10n.setupLoading : voices[selected] ?? selected,
        showChevron: !saving,
      ),
    );
  }

  List<Widget> _failureRows(Object field) {
    final failure = _failures[field];
    if (failure == null) return const [];
    return [
      SettingsInlineError(message: failure.$2),
      _SpeechRow(
        label: context.l10n.setupRetry,
        onTap: () => _save(field, failure.$1),
      ),
    ];
  }

  Future<void> _save(Object field, SettingsFieldCommand command) async {
    if (_busy.contains(field)) return;
    setState(() {
      _busy.add(field);
      _failures.remove(field);
    });
    try {
      await widget.onCommand(command);
    } catch (error) {
      if (mounted) {
        setState(() => _failures[field] = (command, error.toString()));
      }
    } finally {
      if (mounted) setState(() => _busy.remove(field));
    }
  }

  Future<void> _openAccount(_SpeechRecovery recovery) async {
    if (_editingAccount) return;
    setState(() => _editingAccount = true);
    try {
      final id = await recovery.open(context);
      if (mounted && id != null) _reload();
    } finally {
      if (mounted) setState(() => _editingAccount = false);
    }
  }

  void _reload() => ref.invalidate(_speechSetupSnapshotProvider);
}

class _SpeechSetupDialog extends ConsumerStatefulWidget {
  const _SpeechSetupDialog({required this.target, required this.refresh});

  final SpeechSettingsTarget target;
  final bool refresh;

  @override
  ConsumerState<_SpeechSetupDialog> createState() => _SpeechSetupDialogState();
}

class _SpeechSetupDialogState extends ConsumerState<_SpeechSetupDialog> {
  bool _saving = false;
  (String?, String)? _failure;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final canonical = ref.watch(
      settingsStoreProvider.select((state) => state.canonical),
    );
    const empty = GeneralSettingsView();
    final beforeRead = _SpeechSelection(
      widget.target,
      canonical?.general ?? empty,
    );
    final snapshot =
        widget.refresh || canonical == null || beforeRead.options.isEmpty
        ? ref.watch(_speechSetupSnapshotProvider)
        : null;
    final refreshed = snapshot?.asData?.value;
    final general =
        refreshed != null && refreshed.revision >= (canonical?.revision ?? 0)
        ? refreshed.general
        : canonical?.general ?? empty;
    final service = _SpeechSelection(widget.target, general);
    return PopScope<_SpeechRecovery>(
      canPop: !_saving,
      child: AlertDialog(
        title: Text(service.label(context)),
        scrollable: true,
        content: SizedBox(
          width: 380,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              ..._nextStep(service, snapshot),
              if (_failure case (final id, final message)) ...[
                SettingsInlineError(message: message),
                _SpeechRow(label: l10n.setupRetry, onTap: () => _save(id)),
              ],
              if (service.hasSelection)
                _SpeechRow(
                  label: l10n.setupClear,
                  onTap: _saving ? null : () => _save(null),
                ),
              const _SpeechBillingNotice(),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: _saving ? null : () => _dismiss(),
            child: Text(l10n.commonCancel),
          ),
        ],
      ),
    );
  }

  List<Widget> _nextStep(
    _SpeechSelection service,
    AsyncValue<SettingsStateSnapshot>? snapshot,
  ) {
    final l10n = context.l10n;
    if (snapshot?.isLoading == true || _saving) {
      return [_SpeechRow(label: l10n.setupLoading)];
    }
    if (snapshot?.hasError == true) {
      return [
        _SpeechRow(
          label: l10n.settingsStateUnavailable,
          value: l10n.setupRetry,
          onTap: () => ref.invalidate(_speechSetupSnapshotProvider),
        ),
      ];
    }
    return [
      if (service.isUnavailable) _SpeechRow(label: l10n.setupModelUnavailable),
      if (service.options.isNotEmpty)
        for (final option in service.options)
          _SpeechRow(
            label: service.optionLabel(context, option),
            selected: service.selectedId == option.accountId,
            onTap: () => _save(option.accountId),
          )
      else if (snapshot?.asData case final data?)
        for (final recovery in _speechRecoveries(data.value.accounts, [
          service.selectedId,
        ]))
          _SpeechRow(
            label: recovery.label(context),
            value: recovery.account?.name,
            showChevron: true,
            onTap: () => _dismiss(recovery),
          ),
    ];
  }

  Future<void> _save(String? id) async {
    if (_saving) return;
    setState(() {
      _saving = true;
      _failure = null;
    });
    try {
      await ref
          .read(anyworkClientProvider)
          .settingsCommands
          .applySettingsField(widget.target._command(id));
      if (mounted && id != null) _dismiss();
    } catch (error) {
      if (mounted) setState(() => _failure = (id, error.toString()));
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  void _dismiss([_SpeechRecovery? recovery]) {
    if (ModalRoute.isCurrentOf(context) == true) {
      Navigator.of(context).pop(recovery);
    }
  }
}

// This read also publishes canonical settings. Do not watch the revision it
// can change; reopening after an account save and retry explicitly invalidate it.
final _speechSetupSnapshotProvider =
    FutureProvider.autoDispose<SettingsStateSnapshot>((ref) async {
      final snapshot = await ref
          .watch(anyworkClientProvider)
          .settingsCommands
          .refreshCanonical();
      if (snapshot == null ||
          snapshot.state is! ReadyObservedResource<SettingsStateData>) {
        throw StateError('Speech settings snapshot is unavailable');
      }
      return snapshot;
    }, retry: (_, _) => null);

const _voiceKey = 'voice';

enum _SpeechAction { clear }

class _SpeechSelection {
  const _SpeechSelection(this.target, this.settings);

  final SpeechSettingsTarget target;
  final GeneralSettingsView settings;

  bool get _input => target == SpeechSettingsTarget.speechInput;
  String? get selectedId =>
      _input ? settings.speechInputAccountId : settings.readAloudAccountId;
  List<SpeechOptionView> get options =>
      _input ? settings.speechInputOptions : settings.readAloudOptions;
  SpeechOptionView? get selected =>
      options.where((option) => option.accountId == selectedId).firstOrNull;
  bool get hasSelection => selectedId != null;
  bool get isUnavailable => hasSelection && selected == null;

  String label(BuildContext context) =>
      _input ? context.l10n.setupSpeechInput : context.l10n.setupReadAloud;

  String status(BuildContext context) {
    if (selected case final option?) return optionLabel(context, option);
    return isUnavailable
        ? context.l10n.setupModelUnavailable
        : context.l10n.setupChooseModel;
  }

  String optionLabel(BuildContext context, SpeechOptionView option) {
    final l10n = context.l10n;
    final service = _input
        ? l10n.settingsSpeechRecognitionService
        : l10n.settingsSpeechSynthesisService;
    return '$service · ${option.accountName}';
  }
}

List<_SpeechRecovery> _speechRecoveries(
  List<AccountSettingsView> accounts,
  List<String?> preferredIds,
) {
  // These details only choose a repair path; the two canonical option lists
  // alone determine whether an account can be selected for this service.
  final deepSeek = accounts.where(
    (account) =>
        account.protocol == 'deep_seek' ||
        (account.protocol.isEmpty && account.templateId == 'deepseek'),
  );
  for (final id in preferredIds) {
    final selected = deepSeek.where((account) => account.id == id).firstOrNull;
    if (selected != null) return [_SpeechRecovery(selected)];
  }
  return deepSeek.isEmpty
      ? [const _SpeechRecovery(null)]
      : [for (final account in deepSeek) _SpeechRecovery(account)];
}

class _SpeechRecovery {
  const _SpeechRecovery(this.account);

  final AccountSettingsView? account;

  String label(BuildContext context) {
    final l10n = context.l10n;
    final existing = account;
    if (existing == null) return l10n.setupAddDeepSeek;
    if (!existing.enabled) return l10n.setupEnableAccount;
    if (existing.credentialRequired && !existing.hasBearerToken) {
      return l10n.setupAddKey;
    }
    return l10n.setupFixAccount;
  }

  String description(BuildContext context) {
    final action = label(context);
    return account == null ? action : '$action · ${account!.name}';
  }

  Future<String?> open(BuildContext context) => openAccountSetup(
    context,
    accountId: account?.id,
    enableAccount: account?.enabled == false,
    deepSeek: account == null,
  );
}

CheckedPopupMenuItem<T> _choice<T>(
  T value,
  String label, {
  bool selected = false,
}) => CheckedPopupMenuItem<T>(
  value: value,
  checked: selected,
  child: Text(label),
);

class _SpeechRow extends StatelessWidget {
  const _SpeechRow({
    required this.label,
    this.value,
    this.onTap,
    this.selected = false,
    this.showChevron = false,
  });

  final String label;
  final String? value;
  final VoidCallback? onTap;
  final bool selected;
  final bool showChevron;

  @override
  Widget build(BuildContext context) {
    final body = ConstrainedBox(
      constraints: const BoxConstraints(minHeight: kMinInteractiveDimension),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
        child: Row(
          children: [
            Expanded(flex: 2, child: Text(label)),
            if (value case final text?) ...[
              const SizedBox(width: 12),
              Expanded(
                flex: 3,
                child: Text(
                  text,
                  textAlign: TextAlign.end,
                  style: TextStyle(color: context.colors.onSurfaceVariant),
                ),
              ),
            ],
            if (selected || showChevron) ...[
              const SizedBox(width: 6),
              Icon(selected ? Icons.check : Icons.chevron_right, size: 18),
            ],
          ],
        ),
      ),
    );
    return onTap == null
        ? body
        : Semantics(
            button: true,
            selected: selected,
            child: InkWell(onTap: onTap, child: body),
          );
  }
}

class _SpeechBillingNotice extends StatelessWidget {
  const _SpeechBillingNotice();

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(14, 8, 14, 0),
    child: Text(
      context.l10n.settingsSpeechBillingNotice,
      style: Theme.of(context).textTheme.bodySmall,
    ),
  );
}
