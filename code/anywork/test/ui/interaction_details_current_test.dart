import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/interaction_details_connector.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  testWidgets(
    'typed read-only interaction details hide secret question fields',
    (tester) async {
      String? copied;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: const Scaffold(
            body: SingleChildScrollView(
              child: ReadOnlyInteractionDetails(
                id: 'interaction',
                payload: UserInputInteractionPayload(
                  questions: [
                    UserQuestionView(
                      id: 'public',
                      header: '公开问题',
                      question: '公开详情',
                      isSecret: false,
                      options: [
                        UserQuestionOptionView(
                          label: '公开选项',
                          description: '公开说明',
                        ),
                      ],
                    ),
                    UserQuestionView(
                      id: 'secret',
                      header: '秘密问题',
                      question: '秘密详情',
                      isSecret: true,
                      options: [
                        UserQuestionOptionView(
                          label: '秘密选项',
                          description: '秘密说明',
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
      expect(find.text('公开问题'), findsOneWidget);
      expect(find.byType(TextField), findsNothing);
      expect(find.textContaining('公开详情'), findsOneWidget);
      expect(find.textContaining('秘密问题'), findsNothing);
      expect(find.textContaining('秘密详情'), findsNothing);
      final details = tester.element(find.byType(ReadOnlyInteractionDetails));
      expect(
        find.text(
          AppLocalizations.of(details).interactionDetailsSecretQuestionHidden,
        ),
        findsOneWidget,
      );
      expect(find.textContaining('秘密选项'), findsNothing);
      final copy = find.byTooltip(
        AppLocalizations.of(details).interactionCopyQuestion,
      );
      expect(copy, findsOneWidget);
      await tester.tap(copy);
      await tester.pump();
      expect(copied, '公开问题\n公开详情\n- 公开选项 — 公开说明');
      await tester.pumpWidget(const SizedBox.shrink());
      expect(tester.takeException(), isNull);
    },
  );
}
