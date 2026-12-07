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

/// Rounded share of [value] inside [total], in whole percent. Unlike
/// [costBarPercent] a zero share stays zero so a row can show `0%`.
int costSharePercent(String value, String total) {
  final a = _decimal(value), b = _decimal(total);
  if (b.coefficient <= BigInt.zero || a.coefficient <= BigInt.zero) return 0;
  final scale = a.scale > b.scale ? a.scale : b.scale;
  final scaled = _atScale(a, scale), whole = _atScale(b, scale);
  return ((scaled * BigInt.from(200) + whole) ~/ (whole * BigInt.two))
      .toInt()
      .clamp(0, 100);
}

/// Exact sum of canonical decimal amounts, returned at the widest scale.
String sumCostAmounts(Iterable<String> values) {
  var scale = 0;
  for (final value in values) {
    final number = _decimal(value);
    if (number.scale > scale) scale = number.scale;
  }
  var total = BigInt.zero;
  for (final value in values) {
    total += _atScale(_decimal(value), scale);
  }
  final digits = total.toString();
  if (scale == 0) return digits;
  final padded = digits.padLeft(scale + 1, '0');
  return '${padded.substring(0, padded.length - scale)}.'
      '${padded.substring(padded.length - scale)}';
}

/// One deterministic currency order for every readout: USD first, then the
/// remaining codes alphabetically, so streaming updates never reorder labels.
int compareCostCurrencies(String left, String right) {
  if (left == right) return 0;
  if (left == 'USD') return -1;
  if (right == 'USD') return 1;
  return left.compareTo(right);
}
