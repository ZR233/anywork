import 'package:anywork/src/shared/billing/cost_format.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('settled amounts round half up without losing decimal precision', () {
    for (final (input, output) in [
      ('0', r'$0.00'),
      ('0.0000145', r'$0.00'),
      ('0.0049', r'$0.00'),
      ('0.005', r'$0.01'),
      ('1.2', r'$1.20'),
      ('1.235', r'$1.24'),
      ('12345678901234567890.995', r'$12,345,678,901,234,567,891.00'),
    ]) {
      expect(
        formatCostAmount('USD', input, locale: 'en'),
        output,
        reason: input,
      );
    }
    expect(formatCostAmount('JPY', '7', locale: 'en'), 'JPY 7.00');
    expect(formatCostAmount('CNY', '12', locale: 'zh'), '¥12.00');
    expect(formatCostRate('USD', '0.000001', locale: 'en'), 'USD 0.000001');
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
