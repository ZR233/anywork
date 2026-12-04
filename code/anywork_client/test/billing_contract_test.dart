import 'package:anywork_client/models.dart';
import 'package:test/test.dart';

void main() {
  test('custom metered overage preserves exact rate and tariff provenance', () {
    final policy = {
      'kind': 'subscription',
      'overage': {
        'kind': 'metered',
        'value': {
          'kind': 'custom',
          'value': {
            'pricing': {
              'kind': 'rates',
              'currency': 'USD',
              'tiers': [
                {
                  'inputFrom': 0,
                  'outputFrom': 0,
                  'inputPerMtok': '0.0000000000000000000000000001',
                  'outputPerMtok': '0',
                },
              ],
              'weeklyAdjustment': null,
            },
            'source': {
              'kind': 'accountContract',
              'reference': 'fixture',
              'verifiedAt': 1,
              'version': null,
              'serviceTier': null,
            },
          },
        },
      },
    };
    final decoded = BillingPolicy.fromJson(policy);
    final tariff = decoded.overage!.value!.value!;
    expect(
      tariff.pricing.tiers.single.inputPerMtok,
      '0.0000000000000000000000000001',
    );
    expect(decoded.toJson(), policy);
  });

  test(
    'ACP update serializes preserve, clear, and explicit unknown separately',
    () {
      const keep = AcpAccountUpdateView(accountId: 'a', name: 'A');
      const clear = AcpAccountUpdateView(
        accountId: 'a',
        name: 'A',
        billingPolicy: (value: null),
      );
      const unknown = AcpAccountUpdateView(
        accountId: 'a',
        name: 'A',
        billingPolicy: (value: BillingPolicy.unknown()),
      );

      expect(keep.toJson(), isNot(contains('billingPolicy')));
      expect(clear.toJson(), containsPair('billingPolicy', null));
      expect(
        unknown.toJson(),
        containsPair('billingPolicy', {'kind': 'unknown'}),
      );
    },
  );

  test('catalog display rate decoder rejects JSON numbers', () {
    Map<String, Object?> quote(Object rate) => {
      'currency': 'EUR',
      'source': 'fixture',
      'verifiedAt': 5,
      'tiers': [
        {
          'label': 'all',
          'serviceTier': null,
          'inputPerMtok': rate,
          'outputPerMtok': '0',
          'cacheReadPerMtok': null,
          'cacheWritePerMtok': null,
        },
      ],
    };
    final wire = quote('12.0000000000000000001');
    expect(ModelPricingView.fromJson(wire).toJson(), wire);
    expect(() => ModelPricingView.fromJson(quote(12.0)), throwsFormatException);
  });
}
