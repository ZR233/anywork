import 'package:intl/intl.dart';

/// Rounds only the displayed amount. Ledger values and comparisons stay exact.
String formatCostAmount(String currency, String amount, {String? locale}) {
  final value = _decimal(amount);
  final magnitude = value.coefficient.abs();
  final divisor = BigInt.from(10).pow(value.scale > 2 ? value.scale - 2 : 0);
  final cents = value.scale <= 2
      ? magnitude * BigInt.from(10).pow(2 - value.scale)
      : (magnitude + divisor ~/ BigInt.two) ~/ divisor;
  final digits = cents.toString().padLeft(3, '0');
  final symbol = switch (currency) {
    'USD' => r'$',
    'CNY' => '¥',
    _ => '$currency ',
  };
  final sign = value.coefficient.isNegative && cents != BigInt.zero ? '-' : '';
  return _formatDecimal(
    symbol,
    '$sign${digits.substring(0, digits.length - 2)}.${digits.substring(digits.length - 2)}',
    locale: locale,
    minimumFractionDigits: 2,
  );
}

/// Model prices are rates and keep all meaningful fractional digits.
String formatCostRate(String currency, String rate, {String? locale}) =>
    _formatDecimal(
      '$currency ',
      rate,
      locale: locale,
      minimumFractionDigits:
          NumberFormat.currency(name: currency, locale: locale).decimalDigits ??
          0,
    );

String _formatDecimal(
  String symbol,
  String value, {
  required String? locale,
  required int minimumFractionDigits,
}) {
  final format = NumberFormat.decimalPattern(locale);
  final symbols = format.symbols;
  final parts = value.split('.');
  final fraction = (parts.length == 1 ? '' : parts[1])
      .replaceFirst(RegExp(r'0+$'), '')
      .padRight(minimumFractionDigits, '0');
  final negative = parts[0].startsWith('-');
  final digits = negative ? parts[0].substring(1) : parts[0];
  final pattern = symbols.DECIMAL_PATTERN.split('.').first.split(',');
  final groups = <String>[];
  var end = digits.length;
  var width = pattern.last.length;
  while (pattern.length > 1 && end > width) {
    groups.add(digits.substring(end - width, end));
    end -= width;
    if (pattern.length > 2) width = pattern[pattern.length - 2].length;
  }
  groups.add(digits.substring(0, end));
  final whole = groups.reversed.join(symbols.GROUP_SEP);
  final decimal = fraction.isEmpty ? '' : '${symbols.DECIMAL_SEP}$fraction';
  return '${negative ? symbols.MINUS_SIGN : ''}$symbol$whole$decimal';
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
