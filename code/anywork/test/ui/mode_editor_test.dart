import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/modes/mode_editor_dialogs.dart';
import 'package:anywork/src/features/modes/mode_editor_support.dart';
import 'package:anywork/src/features/modes/widgets/mode_workspace_app_bar.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/studio_client.dart'
    show ModeDocument, ModeEditorState, WorkflowTransition, workflowWith;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  testWidgets(
    'compact workspace keeps save and duplicate available at large text',
    (tester) async {
      tester.view.physicalSize = const Size(380, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      var saved = 0;
      var duplicated = 0;
      await tester.pumpWidget(
        _WorkspaceAppBarHost(
          editor: const ModeEditorState(
            dirty: true,
            canUndo: true,
            canRedo: true,
          ),
          onSave: () => saved++,
          onDuplicate: () => duplicated++,
          onOpenPreview: () {},
        ),
      );

      expect(find.byKey(ModeEditorKeys.save).hitTestable(), findsOneWidget);
      expect(find.byKey(ModeEditorKeys.more).hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);

      await tester.tap(find.byKey(ModeEditorKeys.save));
      await tester.pump();
      expect(saved, 1);

      await tester.tap(find.byKey(ModeEditorKeys.more));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Duplicate'));
      await tester.pumpAndSettle();
      expect(duplicated, 1);
    },
  );

  testWidgets(
    'compact preview entry invokes tab navigation, not the run action',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(380, 800);
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      var previewOpens = 0;
      late TabController tabs;
      final l10n = lookupAppLocalizations(const Locale('en'));
      const title = 'A very long custom mode name used at compact width';
      final document = ModeDocument(
        definition: newModeDefinition(
          id: 'mode.compact-test',
          displayName: title,
          order: 10,
          template: ModeTemplateKind.minimal,
          l10n: l10n,
        ),
      );
      await tester.pumpWidget(
        _WorkspaceAppBarHost(
          editor: const ModeEditorState(
            readOnly: true,
            dirty: true,
            busy: true,
          ),
          document: document,
          onSave: () {},
          onDuplicate: () {},
          onOpenPreview: () {
            previewOpens++;
            tabs.index = 1;
          },
          onController: (value) => tabs = value,
        ),
      );

      final preview = find.byKey(ModeEditorKeys.previewShortcut);
      for (final width in [380.0, 420.0]) {
        tester.view.physicalSize = Size(width, 800);
        await tester.pump();

        expect(preview.hitTestable(), findsOneWidget);
        expect(find.byKey(ModeEditorKeys.previewStart), findsNothing);
        expect(find.byTooltip(title), findsOneWidget);
        expect(find.byTooltip(l10n.modeEditorReadOnly), findsOneWidget);
        expect(find.byTooltip(l10n.modeEditorUnsaved), findsOneWidget);
        expect(find.byType(CircularProgressIndicator), findsOneWidget);
        expect(tester.takeException(), isNull);
        await tester.tap(find.byKey(ModeEditorKeys.more));
        // Only advance the menu animation. The busy indicator keeps ticking.
        await tester.pump();
        await tester.pump(kThemeAnimationDuration);
        expect(find.text(l10n.modeEditorReadOnly), findsOneWidget);
        expect(find.text(l10n.modeEditorUnsaved), findsOneWidget);
        expect(tester.takeException(), isNull);
        await tester.tap(find.byKey(ModeEditorKeys.more));
        await tester.pump();
        await tester.pump(kThemeAnimationDuration);
        await tester.tap(preview);
        await tester.pump();

        expect(previewOpens, width == 380 ? 1 : 2);
        expect(tabs.index, 1);
      }
    },
  );

  testWidgets(
    'Transition dialog requires an atomic source and accepts a final target',
    (tester) async {
      final l10n = lookupAppLocalizations(const Locale('en'));
      final workflow = workflowWith(
        minimalWorkflow(l10n),
        transitions: const [],
      );
      WorkflowTransition? submitted;
      await tester.pumpWidget(
        MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          home: Scaffold(
            body: Builder(
              builder: (context) => TextButton(
                onPressed: () async {
                  submitted = await showTransitionDialog(
                    context,
                    workflow: workflow,
                    initialSourceId: 'done',
                  );
                },
                child: const Text('Open transition dialog'),
              ),
            ),
          ),
        ),
      );
      await tester.tap(find.text('Open transition dialog'));
      await tester.pumpAndSettle();

      final source = find.byKey(ModeEditorKeys.detailField('new-source'));
      final target = find.byKey(ModeEditorKeys.detailField('new-target'));
      final confirm = find.byKey(
        const ValueKey('mode-editor-transition-confirm'),
      );
      await tester.tap(confirm);
      await tester.pumpAndSettle();
      expect(find.text(l10n.modeEditorChooseSource), findsOneWidget);
      expect(submitted, isNull);

      await tester.tap(source);
      await tester.pumpAndSettle();
      expect(find.text(l10n.modeEditorDone).hitTestable(), findsNothing);
      await tester.tap(find.text(l10n.modeEditorStart).last);
      await tester.pumpAndSettle();

      await tester.tap(target);
      await tester.pumpAndSettle();
      await tester.tap(find.text(l10n.modeEditorDone).last);
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(ModeEditorKeys.detailField('new-guard')),
        '  Finish after review  ',
      );

      await tester.tap(confirm);
      await tester.pumpAndSettle();
      expect(submitted?.sourceStateId, 'start');
      expect(submitted?.targetStateId, 'done');
      expect(submitted?.guard, 'Finish after review');
    },
  );
}

class _WorkspaceAppBarHost extends StatefulWidget {
  const _WorkspaceAppBarHost({
    required this.editor,
    required this.onSave,
    required this.onDuplicate,
    required this.onOpenPreview,
    this.document,
    this.onController,
  });

  final ModeEditorState editor;
  final ModeDocument? document;
  final VoidCallback onSave;
  final VoidCallback onDuplicate;
  final VoidCallback onOpenPreview;
  final ValueChanged<TabController>? onController;

  @override
  State<_WorkspaceAppBarHost> createState() => _WorkspaceAppBarHostState();
}

class _WorkspaceAppBarHostState extends State<_WorkspaceAppBarHost>
    with SingleTickerProviderStateMixin {
  late final _tabs = TabController(length: 4, vsync: this);

  @override
  void initState() {
    super.initState();
    widget.onController?.call(_tabs);
  }

  @override
  void dispose() {
    _tabs.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
    locale: const Locale('en'),
    localizationsDelegates: AppLocalizations.localizationsDelegates,
    theme: pureStudioTheme(locale: const Locale('en')),
    builder: (context, child) => MediaQuery(
      data: MediaQuery.of(context)
          .copyWith(textScaler: const TextScaler.linear(1.5)),
      child: child!,
    ),
    home: Scaffold(
      appBar: ModeWorkspaceAppBar(
        editor: widget.editor,
        document: widget.document,
        tabs: _tabs,
        onUndo: () {},
        onRedo: () {},
        onDuplicate: widget.onDuplicate,
        onOpenPreview: widget.onOpenPreview,
        onSave: widget.onSave,
        onReload: () {},
        onDelete: () {},
      ),
    ),
  );
}
