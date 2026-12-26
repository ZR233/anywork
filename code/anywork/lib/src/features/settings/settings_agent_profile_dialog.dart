import 'package:material_ui/material_ui.dart';

import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/model_directory.dart';

import '../../l10n/studio_l10n.dart';
import '../../shared/model_route_selector.dart';
import 'agent_profile_acp_accounts.dart';
import 'agent_workspace_mode_label.dart';
import 'settings_common.dart';

class AgentProfileDialog extends StatefulWidget {
  const AgentProfileDialog({
    super.key,
    this.profile,
    required this.accounts,
    required this.onSave,
    this.acpAccounts,
    this.onOpenAcpAccounts,
  });

  final Future<void> Function(AgentProfileDraft) onSave;
  final AgentProfileView? profile;
  final List<ModelSelectionAccount> accounts;
  final AccountsState? acpAccounts;
  final VoidCallback? onOpenAcpAccounts;

  @override
  State<AgentProfileDialog> createState() => _AgentProfileDialogState();
}

class _AgentProfileDialogState extends State<AgentProfileDialog> {
  bool _saving = false;
  String? _error;
  final _formKey = GlobalKey<FormState>();
  late final TextEditingController _id;
  late final TextEditingController _displayName;
  late final TextEditingController _description;
  late final TextEditingController _whenToUse;
  late final TextEditingController _instructions;
  late String _accountId;
  late String _model;
  late bool _acp;
  String? _acpAccountId;
  String? _effort;
  late bool _enabled;
  AgentWorkspaceMode _nativeWorkspaceMode = AgentWorkspaceMode.directory;
  AgentWorkspaceMode _acpWorkspaceMode = AgentWorkspaceMode.directory;

  AgentWorkspaceMode get _workspaceMode =>
      _acp ? _acpWorkspaceMode : _nativeWorkspaceMode;

  void _selectWorkspaceMode(AgentWorkspaceMode? mode) {
    final selected = mode ?? AgentWorkspaceMode.directory;
    setState(() {
      if (_acp) {
        if (selected != AgentWorkspaceMode.review) _acpWorkspaceMode = selected;
      } else {
        _nativeWorkspaceMode = selected;
      }
    });
  }

  @override
  void initState() {
    super.initState();
    final profile = widget.profile;
    _id = TextEditingController(text: profile?.definition.definitionId);
    _displayName = TextEditingController(text: profile?.definition.displayName);
    _description = TextEditingController(text: profile?.definition.description);
    _whenToUse = TextEditingController(text: profile?.definition.whenToUse);
    final binding = profile?.binding;
    _acp = binding is AcpAgentBindingView;
    if (binding is AcpAgentBindingView) _acpAccountId = binding.accountId;
    final native = binding is NativeAgentBindingView ? binding : null;
    _instructions = TextEditingController(text: native?.systemInstructions);
    if (profile == null) {
      final route = ModelRouteQueries.newAgentProfileRoute(widget.accounts);
      _accountId = route.accountId;
      _model = route.modelId;
      _effort = route.effort;
    } else {
      // 保留 canonical account/model/effort；不可解析时只在展示层标记
      // unavailable，不静默改为 options.first 或模型默认 effort，也不阻断
      // 其他字段的保存。
      _accountId = native?.route?.accountId ?? '';
      _model = native?.route?.modelId ?? '';
      _effort = native?.route?.effort;
    }
    _enabled = profile?.enabled ?? true;
    final workspaceMode =
        profile?.workspaceMode ?? AgentWorkspaceMode.directory;
    if (!_acp) {
      _nativeWorkspaceMode = workspaceMode;
    } else if (workspaceMode != AgentWorkspaceMode.review) {
      _acpWorkspaceMode = workspaceMode;
    }
  }

  @override
  void dispose() {
    for (final controller in [
      _id,
      _displayName,
      _description,
      _whenToUse,
      _instructions,
    ]) {
      controller.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final dialog = SettingsFormDialog(
      title: Text(
        widget.profile == null
            ? l10n.settingsAgentProfileAddTitle
            : l10n.settingsAgentProfileEditTitle,
      ),
      content: SizedBox(
        width: 560,
        child: Form(
          key: _formKey,
          child: SingleChildScrollView(
            padding: const EdgeInsets.only(top: 6),
            child: _buildFormFields(context),
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(l10n.commonCancel),
        ),
        FilledButton(
          key: const ValueKey('agent-profile-save'),
          onPressed: _saving ? null : _save,
          child: Text(l10n.settingsSave),
        ),
      ],
    );
    return AbsorbPointer(absorbing: _saving, child: dialog);
  }

  Widget _buildFormFields(BuildContext context) {
    final l10n = context.l10n;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (_error case final message?)
          Text(
            message,
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        _field(
          _id,
          l10n.settingsAgentProfileIdField,
          enabled: widget.profile == null,
        ),
        _field(_displayName, l10n.settingsAgentProfileDisplayNameField),
        _field(_description, l10n.settingsAgentProfileDescriptionField),
        _field(_whenToUse, l10n.settingsAgentProfileWhenToUseField),
        DropdownMenu<bool>(
          key: const ValueKey('agent-profile-backend'),
          initialSelection: _acp,
          expandedInsets: EdgeInsets.zero,
          label: Text(l10n.agentBackendLabel),
          dropdownMenuEntries: [
            DropdownMenuEntry(value: false, label: l10n.acpBackendNativeLabel),
            DropdownMenuEntry(value: true, label: l10n.accountsAcp),
          ],
          onSelected: (value) {
            if (value == null || value == _acp) return;
            setState(() => _acp = value);
          },
        ),
        const SizedBox(height: 10),
        if (_acp)
          _buildAcpAccountField(context)
        else ...[
          _field(
            _instructions,
            l10n.settingsAgentProfileInstructionsField,
            maxLines: 6,
          ),
          _buildModelField(context),
          const SizedBox(height: 10),
          _buildEffortField(context),
        ],
        const SizedBox(height: 12),
        _buildWorkspaceFields(context),
        SwitchListTile(
          key: const ValueKey('agent-profile-enabled'),
          contentPadding: EdgeInsets.zero,
          title: Text(l10n.settingsAgentProfileEnabledTitle),
          subtitle: Text(l10n.settingsAgentProfileEnabledSubtitle),
          value: _enabled,
          onChanged: (value) => setState(() => _enabled = value),
        ),
      ],
    );
  }

  Widget _buildAcpAccountField(BuildContext context) {
    final l10n = context.l10n;
    final state = widget.acpAccounts;
    final accounts =
        state?.accounts.where(
          (account) => account.identity is AcpAccountIdentity,
        ) ??
        const <AccountSummary>[];
    final current = _acpAccountId;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        DropdownButtonFormField<String>(
          key: const ValueKey('agent-profile-acp-account'),
          initialValue: current,
          isExpanded: true,
          decoration: InputDecoration(
            labelText: l10n.settingsAgentProfileAcpAccountField,
          ),
          items: [
            if (current != null &&
                !accounts.any(
                  (account) => account.identity.accountId == current,
                ))
              DropdownMenuItem(
                value: current,
                enabled: false,
                child: Text(
                  agentProfileAcpAccountLabel(context, state, current),
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            for (final account in accounts)
              DropdownMenuItem(
                value: account.identity.accountId,
                child: Text(
                  agentProfileAcpAccountLabel(
                    context,
                    state,
                    account.identity.accountId,
                  ),
                  overflow: TextOverflow.ellipsis,
                ),
              ),
          ],
          // Executability is not form validation. In particular, keep an
          // existing unavailable reference and let the save command apply CAS
          // and canonical reference validation.
          validator: (value) => value == null || value.isEmpty
              ? l10n.settingsAgentProfileRequired
              : null,
          onChanged: (value) => setState(() => _acpAccountId = value),
        ),
        if (accounts.isEmpty &&
            state?.loaded == true &&
            widget.onOpenAcpAccounts != null)
          TextButton(
            onPressed: widget.onOpenAcpAccounts,
            child: Text(l10n.settingsAgentProfileOpenAcpAccounts),
          ),
      ],
    );
  }

  Widget _buildEffortField(BuildContext context) {
    final l10n = context.l10n;
    return DropdownMenu<String?>(
      key: const ValueKey('agent-profile-effort'),
      initialSelection: _effort,
      label: Text(l10n.statusReasoningEffort),
      // 空选择即“默认”：初始态以提示文案呈现；选中默认条目后由
      // 条目 label 接管显示。
      hintText: l10n.settingsAgentProfileEffortDefault,
      expandedInsets: EdgeInsets.zero,
      dropdownMenuEntries: [
        DropdownMenuEntry<String?>(
          value: null,
          label: l10n.settingsAgentProfileEffortDefault,
        ),
        if (_effortUnavailable)
          DropdownMenuEntry<String?>(value: _effort, label: _effort!),
        for (final effort in _efforts)
          DropdownMenuEntry<String?>(value: effort, label: effort),
      ],
      onSelected: (effort) => setState(() => _effort = effort),
    );
  }

  Widget _buildWorkspaceFields(BuildContext context) {
    final l10n = context.l10n;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        KeyedSubtree(
          key: ValueKey(_acp),
          child: DropdownMenu<AgentWorkspaceMode>(
            key: const ValueKey('agent-profile-workspace-mode'),
            initialSelection: _workspaceMode,
            label: Text(l10n.settingsAgentProfileWorkspaceModeField),
            expandedInsets: EdgeInsets.zero,
            dropdownMenuEntries: [
              for (final mode in AgentWorkspaceMode.values)
                if (!_acp || mode != AgentWorkspaceMode.review)
                  DropdownMenuEntry<AgentWorkspaceMode>(
                    value: mode,
                    label: agentWorkspaceModeLabel(context, mode),
                  ),
            ],
            onSelected: _selectWorkspaceMode,
          ),
        ),
        if (!_acp && _workspaceMode == AgentWorkspaceMode.directory)
          Padding(
            padding: const EdgeInsets.only(top: 8, bottom: 10),
            child: Text(l10n.settingsAgentProfileWorkspaceDirectoryHint),
          ),
        if (_workspaceMode == AgentWorkspaceMode.review)
          Padding(
            padding: const EdgeInsets.only(top: 8, bottom: 10),
            child: Text(l10n.settingsAgentProfileWorkspaceReviewHint),
          ),
      ],
    );
  }

  Widget _buildModelField(BuildContext context) {
    return FormField<String>(
      initialValue: _model.isEmpty ? null : _model,
      validator: (value) => _accountId.isEmpty || value == null
          ? context.l10n.settingsAgentProfileRequired
          : null,
      builder: (field) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          SettingsFieldLabel(label: context.l10n.settingsModelField),
          const SizedBox(height: 8),
          _buildModelSelector(context, field),
          if (field.errorText case final error?)
            Padding(
              padding: const EdgeInsets.only(top: 4, left: 8),
              child: Semantics(
                liveRegion: true,
                child: Text(
                  error,
                  style: Theme.of(context).textTheme.bodySmall
                      ?.copyWith(color: Theme.of(context).colorScheme.error),
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _buildModelSelector(
    BuildContext context,
    FormFieldState<String> field,
  ) {
    final options = _modelSelectionOptions;
    return ModelRouteSelector(
      selectorKey: const ValueKey('agent-profile-model'),
      fieldLabel: context.l10n.settingsModelField,
      options: options,
      accountId: _accountId,
      modelId: _model,
      unresolvedLabel: _unavailableRouteLabel(context),
      enabled: options.isNotEmpty,
      onSelected: (option) {
        setState(() {
          _accountId = option.accountId;
          _model = option.modelId;
          _effort = _canonicalEffort(null);
        });
        field.didChange(option.modelId.isEmpty ? null : option.modelId);
      },
    );
  }

  String? _unavailableRouteLabel(BuildContext context) {
    final filtered = modelTextFilterMessage(context, _selectedModel);
    if (filtered != null) return filtered;
    if (!_providerUnavailable && !_modelUnavailable) return null;
    final accountName =
        widget.accounts
            .where((account) => account.id == _accountId)
            .firstOrNull
            ?.name ??
        _accountId;
    return context.l10n.settingsAgentRouteUnavailable(
      [accountName, _model].where((part) => part.isNotEmpty).join(' / '),
    );
  }

  Widget _field(
    TextEditingController controller,
    String label, {
    bool enabled = true,
    bool required = true,
    int maxLines = 1,
  }) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: TextFormField(
        controller: controller,
        enabled: enabled,
        maxLines: maxLines,
        decoration: InputDecoration(labelText: label, errorMaxLines: 4),
        validator: required
            ? (value) => value == null || value.trim().isEmpty
                  ? context.l10n.settingsAgentProfileRequired
                  : null
            : null,
      ),
    );
  }

  Future<void> _save() async {
    if (!_formKey.currentState!.validate()) return;
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await widget.onSave(
        AgentProfileDraft(
          definition: AgentDefinitionView(
            definitionId: _id.text.trim(),
            displayName: _displayName.text.trim(),
            description: _description.text.trim(),
            whenToUse: _whenToUse.text.trim(),
            source: widget.profile?.definition.source ?? '',
            revision: widget.profile?.definition.revision ?? '',
            contentHash: widget.profile?.definition.contentHash ?? '',
          ),
          binding: _acp
              ? AcpAgentBindingView(accountId: _acpAccountId!)
              : NativeAgentBindingView(
                  route: NewThreadModelRoute(
                    accountId: _accountId,
                    modelId: _model,
                    effort: _effort,
                  ),
                  systemInstructions: _instructions.text.trim(),
                ),
          enabled: _enabled,
          workspaceMode: _workspaceMode,
        ),
      );
      if (mounted) Navigator.pop(context);
    } catch (error) {
      if (mounted) {
        setState(() {
          _saving = false;
          _error = error.toString();
        });
      }
    }
  }

  List<AccountModelView> _modelsFor(String accountId) =>
      widget.accounts
          .where((account) => account.id == accountId)
          .firstOrNull
          ?.models ??
      const [];

  AccountModelView? get _selectedModel =>
      _modelsFor(_accountId)
          .where((model) => model.modelId == _model)
          .firstOrNull;

  List<String> get _efforts => _selectedModel?.reasoningEfforts ?? const [];

  bool get _providerUnavailable =>
      _accountId.isNotEmpty &&
      !widget.accounts.any((account) => account.id == _accountId);

  bool get _modelUnavailable => _model.isNotEmpty && _selectedModel == null;

  List<ModelSelectionOption> get _modelSelectionOptions =>
      buildModelSelectionOptions(widget.accounts, type: ModelType.text);

  bool get _effortUnavailable => _effort != null && !_efforts.contains(_effort);

  String? _canonicalEffort(String? candidate) =>
      ModelRouteQueries.agentProfileEffort(_selectedModel, candidate);
}
