import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_feedback.dart';
import '../../settings_layout.dart';
import '../feishu_setup_spec.dart';
import '../widgets/bot_status_widgets.dart';

/// 添加飞书机器人向导视图（支持「扫码创建飞书应用」与「接入已有应用」官方 3 步流程）。
class BotSetupView extends StatefulWidget {
  const BotSetupView({
    super.key,
    required this.manualMode,
    required this.onModeChanged,
    required this.busy,
    required this.modelConfigured,
    required this.nameController,
    required this.appIdController,
    required this.secretController,
    required this.riskAcknowledged,
    required this.onRiskChanged,
    required this.onDraftChanged,
    required this.onStartScan,
    required this.onSaveManual,
    required this.onOpenConsole,
    required this.onBack,
    this.onCopy,
    this.statusBanner,
    this.errorMessage,
  });

  final bool manualMode;
  final ValueChanged<bool> onModeChanged;
  final bool busy;
  final bool modelConfigured;
  final TextEditingController nameController;
  final TextEditingController appIdController;
  final TextEditingController secretController;
  final bool riskAcknowledged;
  final ValueChanged<bool> onRiskChanged;
  final VoidCallback onDraftChanged;
  final VoidCallback onStartScan;
  final VoidCallback onSaveManual;
  final VoidCallback onOpenConsole;
  final VoidCallback onBack;
  final Future<void> Function(String text)? onCopy;
  final Widget? statusBanner;
  final String? errorMessage;

  @override
  State<BotSetupView> createState() => _BotSetupViewState();
}

class _BotSetupViewState extends State<BotSetupView> {
  bool _obscureSecret = true;

  @override
  Widget build(BuildContext context) {
    return SettingsPane(
      maxWidth: 860,
      header: SettingsHeader(
        title: context.l10n.settingsBotsSetupTitle,
        subtitle: '',
        leading: IconButton(
          key: StudioDriverKeys.botsBack,
          tooltip: context.l10n.botsBackToList,
          onPressed: widget.busy ? null : widget.onBack,
          icon: const Icon(Icons.arrow_back),
        ),
      ),
      children: [
        if (widget.statusBanner != null) ...[
          widget.statusBanner!,
          const SizedBox(height: 12),
        ],
        if (widget.errorMessage case final error?) ...[
          SettingsInlineError(message: error),
          const SizedBox(height: 16),
        ],
        if (!widget.modelConfigured) ...[
          BotSurfaceCard(
            tone: StudioTone.warning,
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
            child: Row(
              children: [
                Icon(
                  Icons.warning_amber_rounded,
                  size: 18,
                  color: StudioTone.warning.foreground(context),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    context.l10n.settingsBotsModelMissing,
                    style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: StudioTone.warning.foreground(context),
                      fontWeight: FontWeight.w500,
                    ),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 16),
        ],
        _SetupModeTabs(
          manualMode: widget.manualMode,
          disabled: widget.busy,
          onChanged: widget.onModeChanged,
        ),
        const SizedBox(height: 18),
        if (!widget.manualMode)
          _buildScanCard(context)
        else
          _buildManualSteps(context),
      ],
    );
  }

  Widget _buildScanCard(BuildContext context) {
    return BotSurfaceCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          TextField(
            key: StudioDriverKeys.botsName,
            controller: widget.nameController,
            enabled: !widget.busy,
            onChanged: (_) => widget.onDraftChanged(),
            decoration: InputDecoration(
              labelText: context.l10n.settingsBotsName,
              hintText: context.l10n.botsNameHint,
            ),
          ),
          const SizedBox(height: 14),
          BotPermissionsDisclosure(onCopy: widget.onCopy),
          const SizedBox(height: 14),
          _RiskAckTile(
            value: widget.riskAcknowledged,
            disabled: widget.busy,
            onChanged: widget.onRiskChanged,
          ),
          const SizedBox(height: 18),
          Align(
            alignment: Alignment.centerLeft,
            child: FilledButton.icon(
              key: StudioDriverKeys.botsScan,
              onPressed: widget.busy || !widget.riskAcknowledged
                  ? null
                  : widget.onStartScan,
              icon: const Icon(Icons.qr_code_2_rounded, size: 18),
              label: Text(context.l10n.botsScanStartAction),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildManualSteps(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // 第 1 步：在飞书后台准备应用
        BotSurfaceCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _ManualStepHeading(
                number: 1,
                title: context.l10n.botsManualStep1Title,
                action: OutlinedButton.icon(
                  key: StudioDriverKeys.botsOpenConsoleManual,
                  onPressed: widget.onOpenConsole,
                  icon: const Icon(Icons.open_in_new, size: 16),
                  label: Text(context.l10n.settingsBotsOpenConsole),
                ),
              ),
              const SizedBox(height: 14),
              _StepItemRow(
                icon: Icons.smart_toy_outlined,
                text: context.l10n.botsManualStep1ItemCapability,
              ),
              const SizedBox(height: 10),
              _StepItemRow(
                icon: Icons.admin_panel_settings_outlined,
                text: context.l10n.botsManualStep1ItemPermissions,
                trailing: BotCopyButton(
                  textToCopy: feishuBatchPermissionsJson,
                  label: context.l10n.botsCopyPermissionsJson,
                  onCopy: widget.onCopy,
                  compact: true,
                  outlined: true,
                ),
              ),
              const SizedBox(height: 10),
              _StepItemRow(
                icon: Icons.key_outlined,
                text: context.l10n.botsManualStep1ItemCredentials,
              ),
              const SizedBox(height: 14),
              BotPermissionsDisclosure(onCopy: widget.onCopy),
            ],
          ),
        ),
        const SizedBox(height: 14),

        // 第 2 步：填入凭证并保存
        BotSurfaceCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  const BotStepBadge(number: 2),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Text(
                      context.l10n.botsManualStep2Title,
                      style: Theme.of(context).textTheme.titleSmall
                          ?.copyWith(fontWeight: FontWeight.w600),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 14),
              TextField(
                key: StudioDriverKeys.botsName,
                controller: widget.nameController,
                enabled: !widget.busy,
                onChanged: (_) => widget.onDraftChanged(),
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsName,
                  hintText: context.l10n.botsNameHint,
                ),
              ),
              const SizedBox(height: 12),
              TextField(
                key: StudioDriverKeys.botsAppId,
                controller: widget.appIdController,
                enabled: !widget.busy,
                onChanged: (_) => widget.onDraftChanged(),
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsAppId,
                  hintText: 'cli_xxxxxxxxxxxxxxxx',
                ),
              ),
              const SizedBox(height: 12),
              TextField(
                key: StudioDriverKeys.botsSecret,
                controller: widget.secretController,
                enabled: !widget.busy,
                obscureText: _obscureSecret,
                autocorrect: false,
                enableSuggestions: false,
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsSecret,
                  suffixIcon: IconButton(
                    onPressed: widget.busy
                        ? null
                        : () =>
                              setState(() => _obscureSecret = !_obscureSecret),
                    icon: Icon(
                      _obscureSecret
                          ? Icons.visibility_outlined
                          : Icons.visibility_off_outlined,
                      size: 18,
                    ),
                  ),
                ),
              ),
              const SizedBox(height: 14),
              _RiskAckTile(
                value: widget.riskAcknowledged,
                disabled: widget.busy,
                onChanged: widget.onRiskChanged,
              ),
              const SizedBox(height: 16),
              Align(
                alignment: Alignment.centerLeft,
                child: FilledButton.icon(
                  key: StudioDriverKeys.botsSave,
                  onPressed: widget.busy || !widget.riskAcknowledged
                      ? null
                      : widget.onSaveManual,
                  icon: const Icon(Icons.arrow_forward, size: 18),
                  label: Text(context.l10n.botsSaveAndContinue),
                ),
              ),
            ],
          ),
        ),
        const SizedBox(height: 14),

        // 第 3 步：建立长连接后再订阅事件并发布（严格对齐飞书官方文档顺序）
        BotSurfaceCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  const BotStepBadge(number: 3),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Text(
                      context.l10n.botsManualStep3Title,
                      style: Theme.of(context).textTheme.titleSmall
                          ?.copyWith(fontWeight: FontWeight.w600),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              DecoratedBox(
                decoration: BoxDecoration(
                  color: scheme.primaryContainer.withValues(alpha: 0.45),
                  borderRadius: BorderRadius.circular(10),
                ),
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 9,
                  ),
                  child: Row(
                    children: [
                      Icon(
                        Icons.info_outline,
                        size: 16,
                        color: scheme.onPrimaryContainer,
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          context.l10n.botsManualStep3OrderNote,
                          style: Theme.of(context).textTheme.bodySmall
                              ?.copyWith(
                                color: scheme.onPrimaryContainer,
                                fontWeight: FontWeight.w500,
                              ),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 14),
              _StepItemRow(
                icon: Icons.power_settings_new,
                text: context.l10n.botsManualStep3ItemConnect,
              ),
              const SizedBox(height: 10),
              _StepItemRow(
                icon: Icons.bolt_outlined,
                text: context.l10n.botsManualStep3ItemEvent,
                trailing: BotCopyButton(
                  textToCopy: feishuRequiredEvent,
                  label: context.l10n.botsCopyEventName,
                  onCopy: widget.onCopy,
                  compact: true,
                  outlined: true,
                ),
              ),
              const SizedBox(height: 10),
              _StepItemRow(
                icon: Icons.publish_outlined,
                text: context.l10n.botsManualStep3ItemPublish,
              ),
            ],
          ),
        ),
      ],
    );
  }
}

class _ManualStepHeading extends StatelessWidget {
  const _ManualStepHeading({
    required this.number,
    required this.title,
    required this.action,
  });

  final int number;
  final String title;
  final Widget action;

  @override
  Widget build(BuildContext context) {
    final heading = Row(
      children: [
        BotStepBadge(number: number),
        const SizedBox(width: 10),
        Expanded(
          child: Text(
            title,
            style: Theme.of(context).textTheme.titleSmall
                ?.copyWith(fontWeight: FontWeight.w600),
          ),
        ),
      ],
    );
    return _SetupActionLayout(content: heading, action: action);
  }
}

/// Keep each official setup step's description readable before its action.
class _SetupActionLayout extends StatelessWidget {
  const _SetupActionLayout({
    required this.content,
    required this.action,
    this.actionIndent = 0,
  });

  final Widget content;
  final Widget action;
  final double actionIndent;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final stacked =
          constraints.maxWidth <
          560 * MediaQuery.textScalerOf(context).scale(14) / 14;
      if (stacked) {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            content,
            Padding(
              padding: EdgeInsets.only(left: actionIndent, top: 10),
              child: action,
            ),
          ],
        );
      }
      return Row(
        children: [
          Expanded(child: content),
          const SizedBox(width: 12),
          action,
        ],
      );
    },
  );
}

class _SetupModeTabs extends StatelessWidget {
  const _SetupModeTabs({
    required this.manualMode,
    required this.disabled,
    required this.onChanged,
  });

  final bool manualMode;
  final bool disabled;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHigh.withValues(alpha: 0.65),
        borderRadius: BorderRadius.circular(14),
        border: Border.all(
          color: scheme.outlineVariant.withValues(alpha: 0.45),
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.all(4),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final scan = _ModeTabButton(
              selected: !manualMode,
              icon: Icons.qr_code_scanner_rounded,
              title: context.l10n.settingsBotsScan,
              badge: context.l10n.botsSetupRecommended,
              onTap: disabled ? null : () => onChanged(false),
            );
            final manual = _ModeTabButton(
              buttonKey: StudioDriverKeys.botsManual,
              selected: manualMode,
              icon: Icons.key_outlined,
              title: context.l10n.settingsBotsManual,
              onTap: disabled ? null : () => onChanged(true),
            );
            if (constraints.maxWidth <
                480 * MediaQuery.textScalerOf(context).scale(14) / 14) {
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 4,
                children: [scan, manual],
              );
            }
            return Row(
              spacing: 4,
              children: [
                Expanded(child: scan),
                Expanded(child: manual),
              ],
            );
          },
        ),
      ),
    );
  }
}

class _ModeTabButton extends StatelessWidget {
  const _ModeTabButton({
    this.buttonKey,
    required this.selected,
    required this.icon,
    required this.title,
    this.badge,
    required this.onTap,
  });

  final Key? buttonKey;
  final bool selected;
  final IconData icon;
  final String title;
  final String? badge;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Material(
      color: selected ? scheme.surface : Colors.transparent,
      elevation: selected ? 0.5 : 0,
      borderRadius: BorderRadius.circular(10),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        key: buttonKey,
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              Icon(
                icon,
                size: 17,
                color: selected ? scheme.primary : scheme.onSurfaceVariant,
              ),
              const SizedBox(width: 8),
              Flexible(
                child: Text(
                  title,
                  style: Theme.of(context).textTheme.labelLarge?.copyWith(
                    color: selected
                        ? scheme.onSurface
                        : scheme.onSurfaceVariant,
                    fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  ),
                ),
              ),
              if (badge != null) ...[
                const SizedBox(width: 6),
                BotStatusPill(label: badge!, tone: StudioTone.brand),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _StepItemRow extends StatelessWidget {
  const _StepItemRow({required this.icon, required this.text, this.trailing});

  final IconData icon;
  final String text;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final description = Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Icon(icon, size: 16, color: scheme.onSurfaceVariant),
        const SizedBox(width: 10),
        Expanded(
          child: Text(
            text,
            style: Theme.of(context).textTheme.bodyMedium
                ?.copyWith(color: scheme.onSurface),
          ),
        ),
      ],
    );
    if (trailing == null) return description;
    return _SetupActionLayout(
      content: description,
      action: trailing!,
      actionIndent: 26,
    );
  }
}

class _RiskAckTile extends StatelessWidget {
  const _RiskAckTile({
    required this.value,
    required this.disabled,
    required this.onChanged,
  });

  final bool value;
  final bool disabled;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) {
    final fg = StudioTone.warning.foreground(context);
    final bg = StudioTone.warning.background(context).withValues(alpha: 0.45);
    return Material(
      color: bg,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(color: fg.withValues(alpha: 0.35)),
      ),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        key: StudioDriverKeys.botsRiskAck,
        borderRadius: BorderRadius.circular(12),
        onTap: disabled ? null : () => onChanged(!value),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
          child: Row(
            children: [
              Icon(Icons.shield_outlined, size: 18, color: fg),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  context.l10n.settingsBotsRiskAck,
                  style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                    color: context.colors.onSurface,
                    fontWeight: FontWeight.w500,
                  ),
                ),
              ),
              const SizedBox(width: 10),
              Switch(value: value, onChanged: disabled ? null : onChanged),
            ],
          ),
        ),
      ),
    );
  }
}
