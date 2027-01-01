typedef AccountTableGeometry = ({
  double horizontalStart,
  double horizontalEnd,
  double gap,
  double billingWidth,
  double statusWidth,
  double menuWidth,
});

/// Column geometry shared by the sticky table header and every wide row.
AccountTableGeometry accountTableGeometry(double width, double textScale) {
  final scale = textScale.clamp(1.0, 1.3);
  final compact = width < 760 * scale;
  return (
    horizontalStart: compact ? 14.0 : 22.0,
    horizontalEnd: compact ? 8.0 : 14.0,
    gap: compact ? 10.0 : 16.0,
    billingWidth: (compact ? 90.0 : 102.0) * scale,
    statusWidth: (compact ? 104.0 : 120.0) * scale,
    menuWidth: 36.0,
  );
}
