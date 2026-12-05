import 'package:intl/intl.dart';

/// Formats a canonical decimal for presentation. Never rounds or converts
/// through binary floating point, including for rates and sub-cent amounts.
String formatCostAmount(String currency, String amount, {String? locale}) {
  final format = NumberFormat.currency(name: currency, locale: locale);
  final parts = amount.split('.');
  final fraction = (parts.length == 1 ? '' : parts[1])
      .replaceFirst(RegExp(r'0+$'), '')
      .padRight(format.decimalDigits ?? 0, '0');
  final whole = parts[0].replaceAllMapped(
    RegExp(r'\B(?=(\d{3})+(?!\d))'),
    (_) => format.symbols.GROUP_SEP,
  );
  return '$currency $whole${fraction.isEmpty ? '' : '${format.symbols.DECIMAL_SEP}$fraction'}';
}

/// Compares canonical decimal magnitudes without rounding. Aligning fractional
/// digits also lets the chart compute integer flex weights in one currency.
({BigInt coefficient, int scale}) _decimal(String value) {
  final dot = value.indexOf('.');
  return (
    coefficient: BigInt.parse(value.replaceFirst('.', '')),
    scale: dot < 0 ? 0 : value.length - dot - 1,
  );
}

BigInt _atScale(({BigInt coefficient, int scale}) number, int scale) =>
    number.coefficient * BigInt.from(10).pow(scale - number.scale);

int compareCostAmounts(String left, String right) {
  final a = _decimal(left), b = _decimal(right);
  final scale = a.scale > b.scale ? a.scale : b.scale;
  return _atScale(a, scale).compareTo(_atScale(b, scale));
}

int costBarPercent(String value, String maximum) {
  final a = _decimal(value), b = _decimal(maximum);
  final scale = a.scale > b.scale ? a.scale : b.scale;
  if (b.coefficient <= BigInt.zero || a.coefficient <= BigInt.zero) return 0;
  return (_atScale(a, scale) * BigInt.from(100) ~/ _atScale(b, scale))
      .toInt()
      .clamp(1, 100);
}
