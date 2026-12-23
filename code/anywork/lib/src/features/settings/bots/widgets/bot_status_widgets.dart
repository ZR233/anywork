import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../feishu_setup_spec.dart';

String botConnectionLabel(
  BuildContext context,
  BotConnectionState connection,
) => switch (connection) {
  BotConnectionConnected() => context.l10n.settingsBotsConnectionConnected,
  BotConnectionConnecting() => context.l10n.settingsBotsConnectionConnecting,
  BotConnectionReconnecting() =>
    context.l10n.settingsBotsConnectionReconnecting,
  BotConnectionFailed() => context.l10n.settingsBotsConnectionFailed,
  BotConnectionDisabled() => context.l10n.settingsBotsConnectionIdle,
};

StudioTone botConnectionTone(BotConnectionState connection) =>
    switch (connection) {
      BotConnectionConnected() => StudioTone.success,
      BotConnectionConnecting() => StudioTone.brand,
      BotConnectionReconnecting() => StudioTone.warning,
      BotConnectionFailed() => StudioTone.error,
      BotConnectionDisabled() => StudioTone.neutral,
    };

String botCredentialLabel(
  BuildContext context,
  BotCredentialAvailability availability,
) => switch (availability) {
  BotCredentialAvailability.stored => context.l10n.settingsBotsCredentialStored,
  BotCredentialAvailability.sessionOnly =>
    context.l10n.settingsBotsCredentialSession,
  BotCredentialAvailability.missing =>
    context.l10n.settingsBotsCredentialMissing,
  BotCredentialAvailability.unavailable =>
    context.l10n.settingsBotsCredentialUnavailable,
};

StudioTone botCredentialTone(BotCredentialAvailability availability) =>
    switch (availability) {
      BotCredentialAvailability.stored => StudioTone.success,
      BotCredentialAvailability.sessionOnly => StudioTone.warning,
      BotCredentialAvailability.missing ||
      BotCredentialAvailability.unavailable => StudioTone.error,
    };

String botRegistrationStatusLabel(
  BuildContext context,
  BotRegistrationStatus status,
) => switch (status) {
  BotRegistrationIdle() => context.l10n.settingsBotsRegIdle,
  BotRegistrationPreparing() => context.l10n.settingsBotsRegPreparing,
  BotRegistrationWaiting() => context.l10n.settingsBotsRegWaiting,
  BotRegistrationSlowDown() => context.l10n.settingsBotsRegSlowDown,
  BotRegistrationCommitting() => context.l10n.settingsBotsRegCommitting,
  BotRegistrationCompleted() => context.l10n.settingsBotsRegCompleted,
  BotRegistrationDenied() => context.l10n.settingsBotsRegDenied,
  BotRegistrationExpired() => context.l10n.settingsBotsRegExpired,
  BotRegistrationCancelled() => context.l10n.settingsBotsRegCancelled,
  BotRegistrationFailed() => context.l10n.settingsBotsRegFailed,
};

StudioTone botRegistrationStatusTone(BotRegistrationStatus status) =>
    switch (status) {
      BotRegistrationCompleted() => StudioTone.success,
      BotRegistrationPreparing() ||
      BotRegistrationWaiting() ||
      BotRegistrationSlowDown() ||
      BotRegistrationCommitting() => StudioTone.brand,
      BotRegistrationDenied() || BotRegistrationFailed() => StudioTone.error,
      BotRegistrationExpired() => StudioTone.warning,
      BotRegistrationIdle() || BotRegistrationCancelled() => StudioTone.neutral,
    };

String botSendStatusLabel(BuildContext context, BotSendStatus status) =>
    switch (status) {
      BotSendStatus.succeeded => context.l10n.settingsBotsSendSucceeded,
      BotSendStatus.partial => context.l10n.settingsBotsSendPartial,
      BotSendStatus.rejected => context.l10n.settingsBotsSendRejected,
      BotSendStatus.unknown => context.l10n.settingsBotsSendUnknown,
    };

StudioTone botSendStatusTone(BotSendStatus status) => switch (status) {
  BotSendStatus.succeeded => StudioTone.success,
  BotSendStatus.partial || BotSendStatus.unknown => StudioTone.warning,
  BotSendStatus.rejected => StudioTone.error,
};

String botActivityLabel(BuildContext context, int seconds) {
  final date = DateTime.fromMillisecondsSinceEpoch(seconds * 1000).toLocal();
  final labels = MaterialLocalizations.of(context);
  return DateUtils.isSameDay(date, DateTime.now())
      ? labels.formatTimeOfDay(TimeOfDay.fromDateTime(date))
      : labels.formatShortDate(date);
}

String botFormatTimestamp(BuildContext context, int seconds) {
  final date = DateTime.fromMillisecondsSinceEpoch(seconds * 1000).toLocal();
  final labels = MaterialLocalizations.of(context);
  final time = labels.formatTimeOfDay(TimeOfDay.fromDateTime(date));
  if (DateUtils.isSameDay(date, DateTime.now())) {
    return time;
  }
  return '${labels.formatShortDate(date)} $time';
}

/// 统一的圆角容器卡片，与账号设置页保持一致的现代层次感。
class BotSurfaceCard extends StatelessWidget {
  const BotSurfaceCard({
    super.key,
    required this.child,
    this.tone = StudioTone.neutral,
    this.padding = const EdgeInsets.all(20),
    this.highlighted = false,
  });

  final Widget child;
  final StudioTone tone;
  final EdgeInsetsGeometry padding;
  final bool highlighted;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final background = switch (tone) {
      StudioTone.neutral || StudioTone.active => scheme.surfaceContainerLow,
      StudioTone.brand => scheme.primaryContainer.withValues(alpha: 0.28),
      StudioTone.success => tone.background(context).withValues(alpha: 0.55),
      StudioTone.warning => tone.background(context).withValues(alpha: 0.55),
      StudioTone.error => scheme.errorContainer.withValues(alpha: 0.48),
    };
    final borderColor = switch (tone) {
      StudioTone.neutral || StudioTone.active =>
        highlighted
            ? scheme.primary.withValues(alpha: 0.55)
            : scheme.outlineVariant.withValues(alpha: 0.52),
      StudioTone.brand => scheme.primary.withValues(alpha: 0.42),
      StudioTone.success => tone.foreground(context).withValues(alpha: 0.32),
      StudioTone.warning => tone.foreground(context).withValues(alpha: 0.35),
      StudioTone.error => scheme.error.withValues(alpha: 0.42),
    };

    return Material(
      color: background,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(color: borderColor, width: highlighted ? 1.4 : 1),
      ),
      clipBehavior: Clip.antiAlias,
      child: Padding(padding: padding, child: child),
    );
  }
}

/// 带可选标题、图标与右侧动作的标准化区块卡片。
class BotSectionCard extends StatelessWidget {
  const BotSectionCard({
    super.key,
    required this.title,
    required this.child,
    this.icon,
    this.badge,
    this.trailing,
    this.tone = StudioTone.neutral,
    this.padding = const EdgeInsets.all(20),
  });

  final String title;
  final IconData? icon;
  final Widget? badge;
  final Widget? trailing;
  final Widget child;
  final StudioTone tone;
  final EdgeInsetsGeometry padding;

  @override
  Widget build(BuildContext context) {
    final titleColor = switch (tone) {
      StudioTone.error => Theme.of(context).colorScheme.onErrorContainer,
      StudioTone.warning => tone.foreground(context),
      _ => context.colors.onSurface,
    };

    return BotSurfaceCard(
      tone: tone,
      padding: padding,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              if (icon != null) ...[
                Icon(icon, size: 18, color: titleColor),
                const SizedBox(width: 8),
              ],
              Expanded(
                child: Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      title,
                      style: Theme.of(context).textTheme.titleSmall?.copyWith(
                        color: titleColor,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    ?badge,
                  ],
                ),
              ),
              if (trailing != null) ...[const SizedBox(width: 12), trailing!],
            ],
          ),
          const SizedBox(height: 14),
          child,
        ],
      ),
    );
  }
}

/// 机器人图标容器，支持右下角实时连接状态指示点。
class BotAvatar extends StatelessWidget {
  const BotAvatar({
    super.key,
    this.connection,
    this.size = 44,
    this.icon = Icons.smart_toy_outlined,
  });

  final BotConnectionState? connection;
  final double size;
  final IconData icon;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final radius = size * 0.28;
    final tone = connection == null ? null : botConnectionTone(connection!);
    final dotColor = switch (tone) {
      null => null,
      StudioTone.neutral => scheme.outline,
      final t => t.foreground(context),
    };

    return SizedBox(
      width: size,
      height: size,
      child: Stack(
        clipBehavior: Clip.none,
        children: [
          Container(
            width: size,
            height: size,
            decoration: BoxDecoration(
              color: scheme.primaryContainer.withValues(alpha: 0.72),
              borderRadius: BorderRadius.circular(radius),
            ),
            child: Icon(
              icon,
              size: size * 0.52,
              color: scheme.onPrimaryContainer,
            ),
          ),
          if (dotColor != null)
            Positioned(
              right: -2,
              bottom: -2,
              child: Container(
                width: 13,
                height: 13,
                decoration: BoxDecoration(
                  color: dotColor,
                  shape: BoxShape.circle,
                  border: Border.all(
                    color: scheme.surfaceContainerLow,
                    width: 2.2,
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// 语义状态标签胶囊。
class BotStatusPill extends StatelessWidget {
  const BotStatusPill({
    super.key,
    required this.label,
    required this.tone,
    this.icon,
    this.showDot = false,
    this.monospace = false,
  });

  final String label;
  final StudioTone tone;
  final IconData? icon;
  final bool showDot;
  final bool monospace;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final fg = tone.foreground(context);
    final bg = tone == StudioTone.neutral
        ? scheme.surfaceContainerHigh
        : tone.background(context);

    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 3.5),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (showDot) ...[
            Container(
              width: 6.5,
              height: 6.5,
              decoration: BoxDecoration(color: fg, shape: BoxShape.circle),
            ),
            const SizedBox(width: 6),
          ] else if (icon != null) ...[
            Icon(icon, size: 13, color: fg),
            const SizedBox(width: 5),
          ],
          Flexible(
            child: Text(
              label,
              style: Theme.of(context).textTheme.labelSmall?.copyWith(
                color: fg,
                fontWeight: FontWeight.w600,
                fontFamily: monospace ? 'monospace' : null,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// 带短暂「已复制」状态反馈的复制按钮。
class BotCopyButton extends StatefulWidget {
  const BotCopyButton({
    super.key,
    required this.textToCopy,
    required this.label,
    this.onCopy,
    this.compact = false,
    this.outlined = false,
  });

  final String textToCopy;
  final String label;
  final Future<void> Function(String text)? onCopy;
  final bool compact;
  final bool outlined;

  @override
  State<BotCopyButton> createState() => _BotCopyButtonState();
}

class _BotCopyButtonState extends State<BotCopyButton> {
  bool _copied = false;
  Timer? _timer;

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _handleCopy() async {
    if (widget.onCopy != null) {
      await widget.onCopy!(widget.textToCopy);
    } else {
      await Clipboard.setData(ClipboardData(text: widget.textToCopy));
    }
    if (!mounted) return;
    _timer?.cancel();
    setState(() => _copied = true);
    _timer = Timer(const Duration(milliseconds: 1600), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final icon = Icon(_copied ? Icons.check : Icons.copy_outlined, size: 15);
    final text = Text(_copied ? context.l10n.botsCopied : widget.label);
    final style = widget.compact
        ? const ButtonStyle(
            visualDensity: VisualDensity.compact,
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          )
        : null;
    if (widget.outlined) {
      return OutlinedButton.icon(
        style: style,
        onPressed: _handleCopy,
        icon: icon,
        label: text,
      );
    }
    return TextButton.icon(
      style: style,
      onPressed: _handleCopy,
      icon: icon,
      label: text,
    );
  }
}

/// 可复制的键值对只读展示行。
class BotCopyableFactRow extends StatelessWidget {
  const BotCopyableFactRow({
    super.key,
    required this.label,
    required this.value,
    this.monospace = true,
    this.onCopy,
  });

  final String label;
  final String value;
  final bool monospace;
  final Future<void> Function(String text)? onCopy;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final title = Text(
      label,
      style: Theme.of(context).textTheme.bodySmall?.copyWith(
        color: scheme.onSurfaceVariant,
        fontWeight: FontWeight.w500,
      ),
    );
    final content = Row(
      children: [
        Expanded(
          child: SelectableText(
            value.isEmpty ? '—' : value,
            style: Theme.of(context).textTheme.bodyMedium?.copyWith(
              fontFamily: monospace ? 'monospace' : null,
              fontSize: monospace ? 13 : null,
            ),
          ),
        ),
        if (value.isNotEmpty) ...[
          const SizedBox(width: 8),
          _InlineCopyIcon(value: value, onCopy: onCopy),
        ],
      ],
    );
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final stacked =
              constraints.maxWidth <
              440 * MediaQuery.textScalerOf(context).scale(14) / 14;
          if (stacked) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [title, const SizedBox(height: 6), content],
            );
          }
          return Row(
            children: [
              SizedBox(width: 112, child: title),
              const SizedBox(width: 12),
              Expanded(child: content),
            ],
          );
        },
      ),
    );
  }
}

class _InlineCopyIcon extends StatefulWidget {
  const _InlineCopyIcon({required this.value, this.onCopy});

  final String value;
  final Future<void> Function(String text)? onCopy;

  @override
  State<_InlineCopyIcon> createState() => _InlineCopyIconState();
}

class _InlineCopyIconState extends State<_InlineCopyIcon> {
  bool _copied = false;
  Timer? _timer;

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _copy() async {
    if (widget.onCopy != null) {
      await widget.onCopy!(widget.value);
    } else {
      await Clipboard.setData(ClipboardData(text: widget.value));
    }
    if (!mounted) return;
    _timer?.cancel();
    setState(() => _copied = true);
    _timer = Timer(const Duration(milliseconds: 1500), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    return IconButton(
      visualDensity: VisualDensity.compact,
      tooltip: _copied
          ? context.l10n.botsCopied
          : context.l10n.settingsBotsCopyLink,
      onPressed: _copy,
      icon: Icon(
        _copied ? Icons.check : Icons.copy_outlined,
        size: 16,
        color: _copied
            ? StudioTone.success.foreground(context)
            : context.colors.onSurfaceVariant,
      ),
    );
  }
}

/// 可折叠的飞书权限与事件清单，支持一键复制批量导入 JSON 与事件名。
class BotPermissionsDisclosure extends StatefulWidget {
  const BotPermissionsDisclosure({
    super.key,
    this.initiallyExpanded = false,
    this.onCopy,
  });

  final bool initiallyExpanded;
  final Future<void> Function(String text)? onCopy;

  @override
  State<BotPermissionsDisclosure> createState() =>
      _BotPermissionsDisclosureState();
}

class _BotPermissionsDisclosureState extends State<BotPermissionsDisclosure> {
  late bool _expanded = widget.initiallyExpanded;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Material(
      color: scheme.surfaceContainerLowest,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(color: scheme.outlineVariant.withValues(alpha: 0.45)),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(12),
            onTap: () => setState(() => _expanded = !_expanded),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
              child: Row(
                children: [
                  Icon(
                    Icons.verified_user_outlined,
                    size: 16,
                    color: scheme.onSurfaceVariant,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      context.l10n.botsPermissionsExpandTitle,
                      style: Theme.of(context).textTheme.bodySmall?.copyWith(
                        color: scheme.onSurface,
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                  ),
                  Icon(
                    _expanded ? Icons.expand_less : Icons.expand_more,
                    size: 18,
                    color: scheme.onSurfaceVariant,
                  ),
                ],
              ),
            ),
          ),
          if (_expanded) ...[
            Divider(
              height: 1,
              color: scheme.outlineVariant.withValues(alpha: 0.4),
            ),
            Padding(
              padding: const EdgeInsets.all(14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    children: [
                      for (final scope in feishuRequiredTenantScopes)
                        BotStatusPill(
                          label: scope,
                          tone: StudioTone.neutral,
                          monospace: true,
                        ),
                      const BotStatusPill(
                        label: feishuRequiredEvent,
                        tone: StudioTone.brand,
                        icon: Icons.bolt_outlined,
                        monospace: true,
                      ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      BotCopyButton(
                        textToCopy: feishuBatchPermissionsJson,
                        label: context.l10n.botsCopyPermissionsJson,
                        onCopy: widget.onCopy,
                        compact: true,
                        outlined: true,
                      ),
                      BotCopyButton(
                        textToCopy: feishuRequiredEvent,
                        label: context.l10n.botsCopyEventName,
                        onCopy: widget.onCopy,
                        compact: true,
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// 紧凑步骤序号徽章。
class BotStepBadge extends StatelessWidget {
  const BotStepBadge({super.key, required this.number, this.completed = false});

  final int number;
  final bool completed;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final bg = completed
        ? StudioTone.success.background(context)
        : scheme.primaryContainer;
    final fg = completed
        ? StudioTone.success.foreground(context)
        : scheme.onPrimaryContainer;
    return Container(
      width: 24,
      height: 24,
      alignment: Alignment.center,
      decoration: BoxDecoration(color: bg, shape: BoxShape.circle),
      child: completed
          ? Icon(Icons.check, size: 15, color: fg)
          : Text(
              '$number',
              style: Theme.of(context).textTheme.labelMedium
                  ?.copyWith(color: fg, fontWeight: FontWeight.w700),
            ),
    );
  }
}
