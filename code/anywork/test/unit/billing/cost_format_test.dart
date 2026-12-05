import 'package:anywork/src/shared/billing/cost_format.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('formats zero, large and sub-cent amounts without binary rounding', () {
    for (final (currency, amount, text) in [
      ('USD', '0', 'USD 0.00'),
      ('CNY', '0.00000009', 'CNY 0.00000009'),
      (
        'USD',
        '1234567890123456789012.00001000',
        'USD 1,234,567,890,123,456,789,012.00001',
      ),
      ('JPY', '1234567.01', 'JPY 1,234,567.01'),
    ]) {
      expect(formatCostAmount(currency, amount, locale: 'en'), text);
    }
  });

  test('exact comparison drives integer bars within a currency', () {
    expect(
      compareCostAmounts('9007199254740992.001', '9007199254740992.002'),
      lessThan(0),
    );
    expect(compareCostAmounts('0.10', '0.1000'), 0);
    expect(compareCostAmounts('10.01', '2.02'), greaterThan(0));
    expect(costBarPercent('0.00000003', '0.00000012'), 25);
    expect(costBarPercent('0.00000001', '100.00'), 1);
    expect(costBarPercent('0', '100.00'), 0);
  });
}
