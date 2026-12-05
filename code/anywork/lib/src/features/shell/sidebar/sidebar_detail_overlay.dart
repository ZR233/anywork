part of 'studio_sidebar.dart';

/// 详情卡期望宽度；超过可用窗口时按真实尺寸收敛，窄抽屉中自动收窄。
const double _sidebarDetailCardWidth = 300.0;

/// Reuses the pointer-interactive, bounded Studio detail surface.
class _SidebarHoverDetail extends StatelessWidget {
  const _SidebarHoverDetail({required this.child, required this.detailBuilder});

  final Widget child;
  final WidgetBuilder detailBuilder;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final widthBeside =
          MediaQuery.sizeOf(context).width - constraints.maxWidth - 72;
      final fitsBeside = widthBeside >= 140;
      return StudioHoverDetail(
        maxWidth: fitsBeside
            ? widthBeside.clamp(140, _sidebarDetailCardWidth).toDouble()
            : _sidebarDetailCardWidth,
        positionDelegate: fitsBeside ? _besideRow : null,
        detailBuilder: detailBuilder,
        child: child,
      );
    },
  );

  static Offset _besideRow(TooltipPositionContext geometry) {
    final right = geometry.target.dx + geometry.targetSize.width / 2;
    final maxX = (geometry.overlaySize.width - geometry.tooltipSize.width)
        .clamp(0.0, double.infinity);
    final maxY = (geometry.overlaySize.height - geometry.tooltipSize.height)
        .clamp(0.0, double.infinity);
    return Offset(
      right.clamp(0.0, maxX).toDouble(),
      (geometry.target.dy - geometry.targetSize.height / 2 - 12)
          .clamp(0.0, maxY)
          .toDouble(),
    );
  }
}

/// 详情卡中的一行：前置标识（图标或状态点）+ 值。
class _SidebarDetailRow extends StatelessWidget {
  const _SidebarDetailRow({
    required this.leading,
    required this.value,
    this.monospace = false,
  });

  final Widget leading;
  final String value;
  final bool monospace;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox.square(dimension: 18, child: Center(child: leading)),
          const SizedBox(width: 9),
          Expanded(
            child: Text(
              value,
              style: context.text.bodySmall?.copyWith(
                height: 1.3,
                fontFamily: monospace ? studioCodeFontFamily : null,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// 相对更新时间：一分钟内、分钟、小时、天内使用本地化相对文案，
/// 更早的更新回退为既有列表的绝对时间写法（月/日 时:分），不引入新的
/// 日期格式化依赖。
String _relativeUpdatedLabel(BuildContext context, DateTime updatedAt) {
  final age = DateTime.now().difference(updatedAt);
  if (age.isNegative || age.inSeconds < 60) {
    return context.l10n.sidebarDetailUpdatedNow;
  }
  if (age.inMinutes < 60) {
    return context.l10n.sidebarDetailUpdatedMinutesAgo(age.inMinutes);
  }
  if (age.inHours < 24) {
    return context.l10n.sidebarDetailUpdatedHoursAgo(age.inHours);
  }
  if (age.inDays <= 7) {
    return context.l10n.sidebarDetailUpdatedDaysAgo(age.inDays);
  }
  final hour = updatedAt.hour.toString().padLeft(2, '0');
  final minute = updatedAt.minute.toString().padLeft(2, '0');
  return '${updatedAt.month}/${updatedAt.day} $hour:$minute';
}
