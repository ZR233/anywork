import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_model_reference_connector.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_model_reference_presentation.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_model_reference_provider.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_configuration_bar.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/acp.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'acp_components_support.dart';

void main() {
  test('参考价按原始型号投影单价和组合角色', () {
    final mapped = mapAcpModelReferences(const [
      AcpModelReference(
        modelId: 'neon',
        quote: AcpReferenceRate('3', '15', 'google'),
      ),
      AcpModelReference(
        modelId: 'orchestrator',
        planner: AcpReferenceRate('4', '20', 'google'),
        executor: AcpReferenceRate('1.5', '7.5', 'google'),
      ),
    ]);
    expect(mapped['neon']!.quote!.input, '3');
    expect(mapped['neon']!.quote!.source, 'google');
    expect(mapped['orchestrator']!.quote, isNull);
    expect(mapped['orchestrator']!.planner!.output, '20');
    expect(mapped['orchestrator']!.executor!.output, '7.5');
    expect(mapped['unknown'], isNull);
  });

  test('参考价查询键按账号和无序原始型号值比较且不可变', () {
    final input = ['b', 'a', 'b'];
    final first = AcpModelReferenceKey('one', input);
    input.clear();
    final equivalent = AcpModelReferenceKey('one', ['a', 'b']);
    expect(first, equivalent);
    expect(first.hashCode, equivalent.hashCode);
    expect(first, isNot(AcpModelReferenceKey('two', ['a', 'b'])));
    expect(first, isNot(AcpModelReferenceKey('one', ['a'])));
    expect(() => first.modelIds.clear(), throwsUnsupportedError);
  });

  testWidgets('切换账号后不复用其他账号的报价', (tester) async {
    final scope = ProviderContainer(
      overrides: [
        acpModelReferencesProvider.overrideWith(
          (ref, key) async => key.accountId == 'agy'
              ? const {
                  'gemini-4-neon': AcpModelReferencePresentation(
                    quote: AcpReferenceRatePresentation(
                      '3',
                      '15',
                      'https://example.com',
                    ),
                  ),
                }
              : const {},
        ),
      ],
    );
    addTearDown(scope.dispose);
    Widget app(String account) => UncontrolledProviderScope(
      container: scope,
      child: acpTestApp(
        _TestConfigurationConnector(
          accountId: account,
          state: const AcpConfigurationViewState(
            enabled: true,
            controls: [
              AcpConfigControlPresentation.select(
                id: 'model',
                name: '模型',
                category: AcpConfigCategoryKind.model,
                currentValue: 'gemini-4-neon',
                currentLabel: 'Neon',
                flatOptions: [
                  AcpSelectChoicePresentation(
                    value: 'gemini-4-neon',
                    name: 'Neon',
                  ),
                ],
              ),
            ],
          ),
          onSelectValue: (_, _) {},
          onBooleanChanged: (_, _) {},
          onSelectLegacyMode: (_) {},
        ),
      ),
    );
    await tester.pumpWidget(app('agy'));
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.configControl('model'))),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('参考 · 美元 / 百万 token'), findsOneWidget);
    await tester.pumpWidget(app('other'));
    await tester.pumpAndSettle();
    // Re-open if the menu closed during account replacement.
    if (find
        .byKey(
          ValueKey(AcpViewKeyValues.configChoice('model', 'gemini-4-neon')),
        )
        .evaluate()
        .isEmpty) {
      await tester.tap(
        find.byKey(ValueKey(AcpViewKeyValues.configControl('model'))),
      );
      await tester.pumpAndSettle();
    }
    expect(find.textContaining('参考 · 美元 / 百万 token'), findsNothing);
    expect(find.text('Neon'), findsWidgets);
    expect(tester.takeException(), isNull);
  });

  for (final (width, locale) in [
    (800.0, const Locale('zh')),
    (320.0, const Locale('en')),
  ]) {
    testWidgets('模型参考价菜单在 $width / $locale 保留报价并对齐', (tester) async {
      tester.view.physicalSize = Size(width, 600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      final requests = <AcpModelReferenceKey>[];
      final selected = <(String, String)>[];
      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            acpModelReferencesProvider.overrideWith((ref, key) async {
              requests.add(key);
              return const {
                'gemini-4-neon': AcpModelReferencePresentation(
                  quote: AcpReferenceRatePresentation(
                    '3',
                    '15',
                    'https://example.com/google',
                  ),
                ),
                'gemini-pro-orchestrator': AcpModelReferencePresentation(
                  planner: AcpReferenceRatePresentation(
                    '4',
                    '20',
                    'https://example.com/google',
                  ),
                  executor: AcpReferenceRatePresentation(
                    '1.5',
                    '7.5',
                    'https://example.com/google',
                  ),
                ),
              };
            }),
          ],
          child: MaterialApp(
            locale: locale,
            theme: pureStudioTheme(locale: locale),
            localizationsDelegates: const [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            home: Scaffold(
              body: _TestConfigurationConnector(
                accountId: 'account-1',
                state: const AcpConfigurationViewState(
                  enabled: true,
                  controls: [
                    AcpConfigControlPresentation.select(
                      id: 'model',
                      name: '模型',
                      category: AcpConfigCategoryKind.model,
                      currentValue: 'gemini-4-neon',
                      currentLabel: 'Neon',
                      groups: [
                        AcpSelectGroupPresentation(
                          id: 'group',
                          name: '模型组',
                          options: [
                            AcpSelectChoicePresentation(
                              value: 'gemini-4-neon',
                              name: 'Neon',
                            ),
                            AcpSelectChoicePresentation(
                              value: 'gemini-pro-orchestrator',
                              name: 'Orchestrator (Neon)',
                            ),
                            AcpSelectChoicePresentation(
                              value: 'unknown',
                              name: '未知',
                            ),
                          ],
                        ),
                      ],
                    ),
                  ],
                ),
                onSelectValue: (id, value) => selected.add((id, value)),
                onBooleanChanged: (_, _) {},
                onSelectLegacyMode: (_) {},
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(requests.single.accountId, 'account-1');
      expect(requests.single.modelIds, [
        'gemini-4-neon',
        'gemini-pro-orchestrator',
        'unknown',
      ]);
      await tester.tap(
        find.byKey(ValueKey(AcpViewKeyValues.configControl('model'))),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('模型组'));
      await tester.pumpAndSettle();
      final chinese = locale.languageCode == 'zh';
      final header = find.text(
        chinese ? '参考 · 美元 / 百万 token' : 'Reference · USD / 1M tokens',
      );
      final input = find.text(chinese ? '输入' : 'In');
      final output = find.text(chinese ? '输出' : 'Out');
      final planner = find.text(chinese ? '规划' : 'Planner');
      final executor = find.text(chinese ? '默认执行' : 'Default executor');
      expect(header, findsOneWidget);
      expect(
        find.ancestor(of: header, matching: find.byType(MenuItemButton)),
        findsNothing,
      );
      final appBounds = Offset.zero & Size(width, 600);
      for (final (heading, prices) in [
        (input, ['\$3', '\$4', '\$1.5']),
        (output, ['\$15', '\$20', '\$7.5']),
      ]) {
        expect(heading, findsOneWidget);
        expect(
          tester.getCenter(heading).dy,
          closeTo(tester.getCenter(header).dy, 0.1),
        );
        for (final price in prices) {
          final amount = find.text(price);
          expect(amount, findsOneWidget);
          expect(
            tester.getTopRight(amount).dx,
            closeTo(tester.getTopRight(heading).dx, 0.1),
          );
          final amountBounds = tester.getRect(amount);
          expect(appBounds.contains(amountBounds.topLeft), isTrue);
          expect(appBounds.contains(amountBounds.bottomRight), isTrue);
        }
      }
      Finder choice(String value) =>
          find.byKey(ValueKey(AcpViewKeyValues.configChoice('model', value)));
      final unknown = choice('unknown');
      final current = choice('gemini-4-neon');
      final combo = choice('gemini-pro-orchestrator');
      final comboName = find.text('Orchestrator (Neon)');
      final currentName = find.descendant(
        of: current,
        matching: find.text('Neon'),
      );
      expect(
        find.descendant(of: unknown, matching: find.textContaining('\$')),
        findsNothing,
      );
      expect(
        find.descendant(
          of: combo,
          matching: find.byWidgetPredicate(
            (widget) =>
                widget is Tooltip &&
                (widget.message?.endsWith('\nhttps://example.com/google') ??
                    false),
          ),
        ),
        findsOneWidget,
      );
      for (final label in [currentName, comboName, find.text('未知')]) {
        expect(
          tester.getTopLeft(label).dx,
          closeTo(tester.getTopLeft(header).dx, 0.1),
        );
      }
      for (final (role, input, output) in [
        (planner, '\$4', '\$20'),
        (executor, '\$1.5', '\$7.5'),
      ]) {
        expect(role, findsOneWidget);
        for (final amount in [input, output]) {
          final price = find.descendant(of: combo, matching: find.text(amount));
          expect(price, findsOneWidget);
          expect(
            tester.getCenter(price).dy,
            closeTo(tester.getCenter(role).dy, 0.1),
          );
        }
      }
      expect(
        tester.getCenter(planner).dy,
        lessThan(tester.getCenter(executor).dy),
      );
      if (width == 320) {
        expect(
          tester.getBottomLeft(comboName).dy,
          lessThan(tester.getTopLeft(planner).dy),
        );
      } else {
        final rolesCenter =
            (tester.getTopLeft(planner).dy +
                tester.getBottomLeft(executor).dy) /
            2;
        expect(tester.getCenter(comboName).dy, closeTo(rolesCenter, 0.1));
        expect(
          tester.getTopLeft(planner).dx,
          greaterThan(tester.getTopLeft(comboName).dx),
        );
        expect(tester.getSize(combo).height, inInclusiveRange(56, 64));
        expect(tester.getSize(combo).width, inInclusiveRange(400, 440));
      }
      expect(
        find.descendant(
          of: current,
          matching: find.byIcon(Icons.check_rounded),
        ),
        findsOneWidget,
      );
      // The price cells belong to the choice, not to separate controls.
      await tester.tap(chinese ? find.text('\$20') : unknown);
      await tester.pumpAndSettle();
      expect(selected.single, (
        'model',
        chinese ? 'gemini-pro-orchestrator' : 'unknown',
      ));
      expect(tester.takeException(), isNull);
    });
  }
}

class _TestConfigurationConnector extends ConsumerWidget {
  const _TestConfigurationConnector({
    required this.accountId,
    required this.state,
    required this.onSelectValue,
    required this.onBooleanChanged,
    required this.onSelectLegacyMode,
  });

  final String? accountId;
  final AcpConfigurationViewState state;
  final void Function(String, String) onSelectValue;
  final void Function(String, bool) onBooleanChanged;
  final ValueChanged<String> onSelectLegacyMode;

  @override
  Widget build(BuildContext context, WidgetRef ref) => AcpConfigurationBar(
    state: state,
    references: watchAcpModelReferences(ref, accountId, state.controls),
    onSelectValue: onSelectValue,
    onBooleanChanged: onBooleanChanged,
    onSelectLegacyMode: onSelectLegacyMode,
  );
}
