import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/status_detail_panel.dart';
import '../../shared/studio_context_usage_ring.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/studio_hover_detail.dart';

/// 状态栏上下文读数。
///
/// footer 只画紧凑进度图形，不常驻百分比或 token 数字；读数留在悬浮详情和可访问性值里。图形
/// 以 runtime 已用 token 除以最终自动压缩阈值，填充有界；阈值未知时只画中性底轨，绝不用 `0%`
/// 冒充未知。用量达到阈值只说明需要准备压缩，不表示压缩已经发生。
class ContextUsageReadout extends StatelessWidget {
  const ContextUsageReadout({
    required this.projection,
    this.onCompact,
    this.summaryBuilder,
    this.compacting = false,
    this.compactionFailed = false,
    super.key,
  });

  final StudioContextProjection projection;
  final WidgetBuilder? summaryBuilder;
  final VoidCallback? onCompact;
  final bool compacting;
  final bool compactionFailed;

  @override
  Widget build(BuildContext context) {
    return KeyedSubtree(
      key: StudioDriverKeys.contextUsage(),
      child: StudioHoverDetail(
        maxWidth: 356,
        semanticsLabel: context.l10n.statusContextLabel,
        semanticsValue: _contextSemanticsValue(projection),
        detailBuilder: (context) => KeyedSubtree(
          key: StudioDriverKeys.contextUsageDetail(),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _ContextDetail(
                projection: projection,
                onCompact: onCompact,
                compacting: compacting,
                compactionFailed: compactionFailed,
              ),
              if (summaryBuilder case final builder?) Builder(builder: builder),
            ],
          ),
        ),
        child: SizedBox.square(
          dimension: 32,
          child: Center(
            child: ContextUsageRing(
              progress: _clampedProgress(projection),
              trackColor: context.colors.outlineVariant,
              progressColor: _progressColor(context, projection),
            ),
          ),
        ),
      ),
    );
  }
}

class _ContextDetail extends StatelessWidget {
  const _ContextDetail({
    required this.projection,
    this.onCompact,
    required this.compacting,
    required this.compactionFailed,
  });

  final StudioContextProjection projection;
  final VoidCallback? onCompact;
  final bool compacting;
  final bool compactionFailed;

  @override
  Widget build(BuildContext context) {
    final limit = _compactLimitOf(projection);
    final maxWindow = _knownTokens(projection.maxContextWindow);
    return StatusDetailPanel(
      title: context.l10n.statusContextLabel,
      children: [
        _ContextHero(
          used: projection.contextTokens,
          limit: limit,
          percentLabel: _percentLabel(projection),
          emphasize: limit != null && (projection.contextTokens ?? -1) >= limit,
        ),
        const SizedBox(height: 8),
        _ContextProgressBar(
          progress: _clampedProgress(projection),
          color: _progressColor(context, projection),
          trackColor: context.colors.outlineVariant,
        ),
        const SizedBox(height: 4),
        OverflowBar(
          spacing: 8,
          alignment: MainAxisAlignment.spaceBetween,
          overflowAlignment: OverflowBarAlignment.end,
          children: [
            if (limit != null && projection.contextTokens != null)
              Text(
                '${context.l10n.statusContextRemainingLabel} ${_remainingLabel(context, projection.contextTokens!, limit)}',
                textAlign: TextAlign.end,
                style: context.text.bodySmall?.copyWith(
                  color: context.colors.onSurfaceVariant,
                ),
              ),
            TextButton.icon(
              key: StudioDriverKeys.compactContext(),
              onPressed: onCompact,
              icon: compacting
                  ? const SizedBox.square(
                      dimension: 14,
                      child: CircularProgressIndicator(strokeWidth: 1.5),
                    )
                  : null,
              label: Text(
                compacting
                    ? context.l10n.statusCompacting
                    : context.l10n.statusCompactNow,
              ),
              style: TextButton.styleFrom(
                textStyle: context.text.labelLarge,
                minimumSize: const Size(0, 32),
                tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                visualDensity: VisualDensity.standard,
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 4,
                ),
              ),
            ),
          ],
        ),
        if (compactionFailed)
          Semantics(
            liveRegion: true,
            child: Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                context.l10n.statusCompactionFailed,
                style: context.text.bodySmall?.copyWith(
                  color: context.colors.error,
                ),
              ),
            ),
          ),
        if (maxWindow != null && maxWindow != limit)
          StatusDetailRow(
            label: context.l10n.statusModelMaxContextLabel,
            value: formatTokenCount(maxWindow),
          ),
      ],
    );
  }
}

/// 首区读数：已用量 / 压缩阈值与百分比，是详情里唯一放大的一行。
class _ContextHero extends StatelessWidget {
  const _ContextHero({
    required this.used,
    required this.limit,
    required this.percentLabel,
    required this.emphasize,
  });

  final int? used;
  final int? limit;
  final String percentLabel;
  final bool emphasize;

  @override
  Widget build(BuildContext context) {
    final amountStyle = context.text.titleLarge?.copyWith(
      fontWeight: FontWeight.w600,
      color: context.colors.onSurface,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    final percentStyle = context.text.titleMedium?.copyWith(
      fontWeight: FontWeight.w700,
      color: limit == null
          ? context.colors.onSurfaceVariant
          : emphasize
          ? context.colors.error
          : context.colors.onSurface,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    return OverflowBar(
      spacing: 12,
      overflowSpacing: 2,
      alignment: MainAxisAlignment.spaceBetween,
      overflowAlignment: OverflowBarAlignment.end,
      children: [
        Text(
          '${formatTokenCount(used)} / ${formatTokenCount(limit)}',
          style: amountStyle,
        ),
        Text(percentLabel, style: percentStyle),
      ],
    );
  }
}

/// 横向进度条：填充按阈值有界，超过阈值时以整条满格的强调色表达。
class _ContextProgressBar extends StatelessWidget {
  const _ContextProgressBar({
    required this.progress,
    required this.color,
    required this.trackColor,
  });

  final double? progress;
  final Color color;
  final Color trackColor;

  @override
  Widget build(BuildContext context) {
    return ClipRRect(
      borderRadius: BorderRadius.circular(StudioRadii.pill),
      child: LinearProgressIndicator(
        value: progress ?? 0,
        minHeight: 4,
        backgroundColor: trackColor.withValues(alpha: 0.5),
        color: progress == null ? Colors.transparent : color,
      ),
    );
  }
}

/// 最终生效的压缩阈值；非正值与缺失都表示未知，不能当作零分母。
int? _compactLimitOf(StudioContextProjection projection) {
  return _knownTokens(projection.autoCompactLimit);
}

int? _knownTokens(int? value) {
  return value != null && value > 0 ? value : null;
}

/// footer 图形的填充比例；阈值未知时为 `null`，超过阈值时截断为满格。
double? _clampedProgress(StudioContextProjection projection) {
  final limit = _compactLimitOf(projection);
  final used = projection.contextTokens;
  if (limit == null || used == null) return null;
  return (used / limit).clamp(0.0, 1.0);
}

Color _progressColor(BuildContext context, StudioContextProjection projection) {
  final progress = _clampedProgress(projection);
  if (progress == null) {
    return context.colors.onSurfaceVariant;
  }
  if (progress >= 1) {
    return context.colors.error;
  }
  if (progress >= 0.72) {
    return context.statusColors.warning;
  }
  return context.statusColors.activeIndicator;
}

/// 非零但不足 1% 的读数，避免与真实零的 `0%` 视觉混同。
const _belowOnePercentLabel = '<1%';

String _percentLabel(StudioContextProjection projection) {
  final limit = _compactLimitOf(projection);
  final used = projection.contextTokens;
  if (limit == null || used == null) return tokenCountUnknown;
  if (used <= 0) {
    return '0%';
  }
  // 向下取整：不足 1% 显示 `<1%`；未达阈值不会因四舍五入提前显示 100%；
  // 达到或超过阈值时保留真实比例（例如 118%）。
  final percent = (used / limit * 100).floor();
  return percent == 0 ? _belowOnePercentLabel : '$percent%';
}

String _remainingLabel(BuildContext context, int used, int limit) {
  final remaining = limit - used;
  if (remaining < 0) {
    return context.l10n.statusContextOverLimitValue(
      formatTokenCount(-remaining),
    );
  }
  return formatTokenCount(remaining);
}

/// 可访问性读数：详情只在悬停时出现，因此触发控件自己报告已用与阈值。
String _contextSemanticsValue(StudioContextProjection projection) {
  final limit = _compactLimitOf(projection);
  final used = projection.contextTokens?.toString() ?? tokenCountUnknown;
  if (limit == null) {
    return '$used / $tokenCountUnknown';
  }
  return '$used / $limit · ${_percentLabel(projection)}';
}
