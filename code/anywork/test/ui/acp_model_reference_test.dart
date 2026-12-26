import 'package:anywork/src/features/conversation/acp/connectors/acp_model_reference_connector.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_model_reference_presentation.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_model_reference_provider.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_configuration_bar.dart';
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

  testWidgets('模型菜单仅显示 Rust 投影的参考价，保留分组、选择及组合价格', (tester) async {
    tester.view.physicalSize = const Size(320, 600);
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
        child: acpTestApp(
          _TestConfigurationConnector(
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
                          name: '组合',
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
    final header = find.text('参考 · 美元 / 百万 token');
    expect(header, findsOneWidget);
    expect(
      find.ancestor(of: header, matching: find.byType(MenuItemButton)),
      findsNothing,
    );
    expect(find.text('输入'), findsOneWidget);
    expect(find.text('输出'), findsOneWidget);
    expect(find.text('规划'), findsOneWidget);
    expect(find.text('默认执行'), findsOneWidget);
    for (final amount in ['\$3', '\$15', '\$4', '\$20', '\$1.5', '\$7.5']) {
      expect(find.text(amount), findsOneWidget);
    }
    expect(
      tester.getTopRight(find.text('\$3')).dx,
      closeTo(tester.getTopRight(find.text('\$4')).dx, 0.1),
    );
    expect(
      tester.getTopRight(find.text('\$15')).dx,
      closeTo(tester.getTopRight(find.text('\$20')).dx, 0.1),
    );
    expect(
      tester.getTopRight(find.text('输出')).dx,
      closeTo(tester.getTopRight(find.text('\$20')).dx, 0.1),
    );
    final unknown = find.byKey(
      ValueKey(AcpViewKeyValues.configChoice('model', 'unknown')),
    );
    expect(
      find.descendant(of: unknown, matching: find.textContaining('参考')),
      findsNothing,
    );
    final current = find.byKey(
      ValueKey(AcpViewKeyValues.configChoice('model', 'gemini-4-neon')),
    );
    expect(
      find.descendant(of: current, matching: find.byIcon(Icons.check_rounded)),
      findsOneWidget,
    );
    await tester.tap(unknown);
    await tester.pumpAndSettle();
    expect(selected.single, ('model', 'unknown'));
    expect(tester.takeException(), isNull);
  });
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
