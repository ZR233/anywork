import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/account_domains.dart';

import 'package:anywork_client/studio_client.dart';

import '../../l10n/studio_l10n.dart';
import '../../shared/model_route_selector.dart';
import '../../shared/studio_driver_keys.dart';
import 'settings_views.dart' show settingsRoleCommandPendingProvider;
import '../../presentation/providers/settings_store.dart';

/// Observes Client facts and dispatches role intents for one stable role.
class AgentRouteConnector extends ConsumerWidget {
  const AgentRouteConnector({super.key, required this.role});

  final String role;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final roles = ref.watch(
      settingsStoreProvider.select((state) => state.canonical?.roles),
    );
    final accounts = ref.watch(modelSelectionAccountsProvider);
    final route = ModelRouteQueries.roleRoute(
      accounts: accounts,
      roles: roles ?? const <RoleSettingsView>[],
      role: role,
    );
    final options = buildModelSelectionOptions(accounts, type: ModelType.text);
    final pending = ref.watch(
      settingsRoleCommandPendingProvider(role).select((state) => state.pending),
    );
    final unresolvedLabel =
        modelTextFilterMessage(context, route.descriptor) ??
        (route.unavailable
            ? context.l10n.settingsAgentRouteUnavailable(
                [
                  route.accountId,
                  route.modelId,
                ].where((part) => part.isNotEmpty).join(' / '),
              )
            : route.descriptor == null
            ? (options.isEmpty
                  ? context.l10n.modelTextFilterEmpty
                  : context.l10n.settingsDefaultModel)
            : null);
    final commands = ref.read(anyworkClientProvider).settingsCommands;

    Future<void> report(Future<void> Function() action) async {
      try {
        await action();
      } catch (error) {
        if (!context.mounted) return;
        final messenger = ScaffoldMessenger.of(context);
        messenger.hideCurrentSnackBar();
        messenger.showSnackBar(SnackBar(content: Text(error.toString())));
      }
    }

    return AgentRouteView(
      role: role,
      selectedAccountId: route.accountId,
      selectedModel: route.modelId,
      selectedEffort: route.effort,
      options: options,
      efforts: route.descriptor?.reasoningEfforts ?? const [],
      unresolvedLabel: unresolvedLabel,
      pending: pending,
      onModelChanged: (option) {
        if (option.accountId == route.accountId &&
            option.modelId == route.modelId) {
          return Future<void>.value();
        }
        return report(
          () => commands.setRoleModelField(
            roleKey: role,
            accountId: option.accountId,
            modelId: option.modelId,
          ),
        );
      },
      onEffortChanged: (effort) => report(
        () =>
            commands.setRoleReasoningEffortField(roleKey: role, effort: effort),
      ),
    );
  }
}

/// Renders the supplied role route; it neither observes nor resolves defaults.
class AgentRouteView extends StatelessWidget {
  const AgentRouteView({
    super.key,
    required this.role,
    required this.selectedAccountId,
    required this.selectedModel,
    required this.selectedEffort,
    required this.options,
    required this.efforts,
    required this.unresolvedLabel,
    this.pending = false,
    required this.onModelChanged,
    required this.onEffortChanged,
  });

  final String role;
  final String selectedAccountId;
  final String selectedModel;
  final String? selectedEffort;
  final List<ModelSelectionOption> options;
  final List<String> efforts;
  final String? unresolvedLabel;
  final bool pending;
  final FutureOr<void> Function(ModelSelectionOption option) onModelChanged;
  final FutureOr<void> Function(String effort) onEffortChanged;

  @override
  Widget build(BuildContext context) {
    final modelSelector = InputDecorator(
      decoration: InputDecoration(
        labelText: context.l10n.settingsModelField,
        contentPadding: const EdgeInsets.symmetric(
          horizontal: 12,
          vertical: 11,
        ),
      ),
      child: Row(
        children: [
          Expanded(
            child: Align(
              alignment: Alignment.centerLeft,
              child: ModelRouteSelector(
                selectorKey: StudioDriverKeys.settingsRoleModel(role),
                fieldLabel: context.l10n.settingsModelField,
                options: options,
                accountId: selectedAccountId,
                modelId: selectedModel,
                unresolvedLabel: unresolvedLabel,
                enabled: options.isNotEmpty && !pending,
                onSelected: onModelChanged,
                optionKeyBuilder: (option) =>
                    StudioDriverKeys.settingsRoleModelOption(
                      role,
                      option.accountId,
                      option.modelId,
                    ),
              ),
            ),
          ),
          if (pending)
            const Padding(
              padding: EdgeInsets.only(left: 8),
              child: SizedBox.square(
                dimension: 12,
                child: CircularProgressIndicator(strokeWidth: 1.5),
              ),
            ),
        ],
      ),
    );
    final effortUnresolvedLabel =
        selectedEffort != null && !efforts.contains(selectedEffort)
        ? context.l10n.settingsAgentRouteUnavailable(selectedEffort!)
        : selectedEffort == null && efforts.isNotEmpty
        ? context.l10n.statusModelRouteUnavailable
        : null;
    final effortSelector = DropdownMenu<String>(
      key: StudioDriverKeys.settingsRoleEffort(role),
      initialSelection: selectedEffort,
      label: Text(
        context.l10n.statusReasoningEffort,
        maxLines: 1,
        softWrap: false,
      ),
      hintText: effortUnresolvedLabel,
      expandedInsets: EdgeInsets.zero,
      enabled: efforts.isNotEmpty && !pending,
      dropdownMenuEntries: [
        for (final effort in efforts)
          DropdownMenuEntry<String>(
            value: effort,
            label: effort,
            labelWidget: KeyedSubtree(
              key: StudioDriverKeys.settingsRoleEffortOption(role, effort),
              child: Text(effort, overflow: TextOverflow.ellipsis),
            ),
          ),
      ],
      onSelected: (effort) {
        if (effort != null) {
          final result = onEffortChanged(effort);
          if (result is Future<void>) unawaited(result);
        }
      },
    );
    return LayoutBuilder(
      builder: (context, constraints) {
        final textScaler = MediaQuery.textScalerOf(context);
        if (constraints.maxWidth < textScaler.scale(620)) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              modelSelector,
              const SizedBox(height: 10),
              effortSelector,
            ],
          );
        }
        return Row(
          crossAxisAlignment: CrossAxisAlignment.center,
          children: [
            Expanded(flex: 3, child: modelSelector),
            const SizedBox(width: 12),
            Expanded(flex: 2, child: effortSelector),
          ],
        );
      },
    );
  }
}
