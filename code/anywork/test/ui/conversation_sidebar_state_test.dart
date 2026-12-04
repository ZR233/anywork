import 'package:anywork/src/features/conversation/workspace/conversation_sidebar_state.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('ConversationSidebarState', () {
    test('agent info toggles independently and returns from a file', () {
      const info = ConversationSidebarPanelKind.agentInfo;
      const file = ConversationSidebarPanelKind.file;
      final state = ConversationSidebarState<String>()
        ..reconcileAvailable({info});
      expect(state.isPanelOpen(info), isFalse);
      state.togglePanel(info);
      expect(state.isPanelOpen(info), isTrue);
      expect(state.layoutModeFor(info), ConversationSidebarLayoutMode.split);

      state.toggleLayoutMode(info);
      state.openFile('AGENTS.md');
      expect(state.isPanelOpen(file), isTrue);
      state.closeFile(remainingAvailable: [info]);
      expect(state.isPanelOpen(info), isTrue);
      expect(state.layoutModeFor(info), ConversationSidebarLayoutMode.expanded);
      state.togglePanel(info);
      expect(state.isOpen, isFalse);
      state.toggleSidebar(availableOrder: [info]);
      expect(state.isPanelOpen(info), isTrue);
    });

    test('new pending plan opens in split mode by default', () {
      final state = ConversationSidebarState<String>();

      state.observePlan(identity: 'interaction:1', pending: true);

      expect(state.isOpen, isTrue);
      expect(state.activeKind, ConversationSidebarPanelKind.plan);
      expect(
        state.layoutModeFor(
          ConversationSidebarPanelKind.plan,
          defaultMode: ConversationSidebarLayoutMode.split,
        ),
        ConversationSidebarLayoutMode.split,
      );
    });

    test('narrow pending plan waits for an explicit open', () {
      final state = ConversationSidebarState<String>();
      state.observePlan(
        identity: 'interaction:narrow',
        pending: true,
        openPending: false,
      );
      expect(state.isOpen, isFalse);
      state.observePlan(identity: 'interaction:narrow', pending: true);
      expect(state.isOpen, isFalse);
      state.togglePanel(ConversationSidebarPanelKind.plan);
      expect(state.isPanelOpen(ConversationSidebarPanelKind.plan), isTrue);
    });

    test('new pending plan preserves an open reading panel', () {
      final state = ConversationSidebarState<String>()
        ..openPanel(ConversationSidebarPanelKind.workflow);
      state.observePlan(identity: 'interaction:1', pending: true);
      expect(state.isPanelOpen(ConversationSidebarPanelKind.workflow), isTrue);
    });

    test(
      'repeated observation preserves user expansion, switch, and collapse',
      () {
        final state = ConversationSidebarState<String>()
          ..observePlan(identity: 'interaction:1', pending: true)
          ..toggleLayoutMode(
            ConversationSidebarPanelKind.plan,
            defaultMode: ConversationSidebarLayoutMode.split,
          );
        expect(
          state.layoutModeFor(
            ConversationSidebarPanelKind.plan,
            defaultMode: ConversationSidebarLayoutMode.split,
          ),
          ConversationSidebarLayoutMode.expanded,
        );

        state.observePlan(identity: 'interaction:1', pending: true);
        expect(state.isOpen, isTrue);
        expect(
          state.layoutModeFor(
            ConversationSidebarPanelKind.plan,
            defaultMode: ConversationSidebarLayoutMode.split,
          ),
          ConversationSidebarLayoutMode.expanded,
        );

        state
          ..openPanel(ConversationSidebarPanelKind.workflow)
          ..observePlan(identity: 'interaction:1', pending: true);
        expect(state.activeKind, ConversationSidebarPanelKind.workflow);

        state
          ..collapse()
          ..observePlan(identity: 'interaction:1', pending: true);
        expect(state.isOpen, isFalse);

        // New pending interaction restores split default.
        state.observePlan(identity: 'interaction:2', pending: true);
        expect(state.isOpen, isTrue);
        expect(state.activeKind, ConversationSidebarPanelKind.plan);
        expect(
          state.layoutModeFor(
            ConversationSidebarPanelKind.plan,
            defaultMode: ConversationSidebarLayoutMode.split,
          ),
          ConversationSidebarLayoutMode.split,
        );
      },
    );

    test(
      'read-only plan transition closes pending view and uses split default',
      () {
        final state = ConversationSidebarState<String>()
          ..observePlan(identity: 'interaction:1', pending: true);
        expect(state.isOpen, isTrue);

        state.observePlan(identity: 'plan:2', pending: false);
        expect(state.isOpen, isFalse);
        expect(state.activeKind, ConversationSidebarPanelKind.plan);

        state.openPanel(
          ConversationSidebarPanelKind.plan,
          defaultMode: ConversationSidebarLayoutMode.split,
        );
        expect(state.isOpen, isTrue);
        expect(
          state.layoutModeFor(ConversationSidebarPanelKind.plan),
          ConversationSidebarLayoutMode.split,
        );

        state.observePlan(identity: null, pending: false);
        expect(state.isOpen, isFalse);
        expect(state.activeKind, isNull);
      },
    );

    test(
      'openFile and closeFile restore previous active panel when available',
      () {
        final state = ConversationSidebarState<String>()
          ..openPanel(ConversationSidebarPanelKind.workflow)
          ..openFile('README.md');

        expect(state.isOpen, isTrue);
        expect(state.activeKind, ConversationSidebarPanelKind.file);
        expect(state.file, 'README.md');

        state.closeFile(
          remainingAvailable: const [
            ConversationSidebarPanelKind.workflow,
            ConversationSidebarPanelKind.todo,
          ],
        );
        expect(state.file, isNull);
        expect(state.isOpen, isTrue);
        expect(state.activeKind, ConversationSidebarPanelKind.workflow);

        state
          ..openFile('DESIGN.md')
          ..closeFile(
            remainingAvailable: const [ConversationSidebarPanelKind.todo],
          );
        expect(state.isOpen, isFalse);
        expect(state.activeKind, isNull);
      },
    );

    test('history restores the current Plan and keeps its own layout', () {
      const current = ConversationSidebarPanelKind.plan;
      const history = ConversationSidebarPanelKind.planHistory;
      final state = ConversationSidebarState<String>()
        ..observePlan(identity: 'interaction:1', pending: true)
        ..openTemporaryPanel(history);

      expect(state.activeKind, history);
      expect(state.layoutModeFor(history), ConversationSidebarLayoutMode.split);
      state
        ..toggleLayoutMode(history)
        ..togglePanel(history)
        ..observePlan(identity: 'interaction:1', pending: true);
      expect(state.isOpen, isFalse);
      state.togglePanel(history);
      expect(state.activeKind, history);
      expect(state.isOpen, isTrue);
      expect(
        state.layoutModeFor(history),
        ConversationSidebarLayoutMode.expanded,
      );

      state.closeTemporaryPanel(history, remainingAvailable: [current]);
      expect(state.activeKind, current);
      expect(state.isOpen, isTrue);
      expect(state.layoutModeFor(current), ConversationSidebarLayoutMode.split);

      state
        ..openTemporaryPanel(history)
        ..observePlan(identity: 'interaction:2', pending: true)
        ..closeTemporaryPanel(history, remainingAvailable: [current]);
      expect(state.activeKind, current);
      expect(state.isOpen, isTrue);
    });

    const current = ConversationSidebarPanelKind.plan;
    const history = ConversationSidebarPanelKind.planHistory;
    const file = ConversationSidebarPanelKind.file;
    for (final (background, foreground) in [(history, file), (file, history)]) {
      test(
        'closing background ${background.name} preserves the return target',
        () {
          final state = ConversationSidebarState<String>()
            ..observePlan(identity: 'interaction:1', pending: true)
            ..openTemporaryPanel(background)
            ..openTemporaryPanel(foreground)
            ..closeTemporaryPanel(
              background,
              remainingAvailable: [current, foreground],
            );

          expect(state.isPanelOpen(foreground), isTrue);
          state.closeTemporaryPanel(foreground, remainingAvailable: [current]);
          expect(state.isPanelOpen(current), isTrue);
        },
      );
    }

    test('reopening a background tab preserves an acyclic return chain', () {
      final state = ConversationSidebarState<String>()
        ..observePlan(identity: 'interaction:1', pending: true)
        ..openTemporaryPanel(history)
        ..openFile('notes.md')
        ..openTemporaryPanel(history)
        ..closeTemporaryPanel(history, remainingAvailable: [current, file]);

      expect(state.isPanelOpen(file), isTrue);
      state.closeFile(remainingAvailable: [current]);
      expect(state.isPanelOpen(current), isTrue);
    });

    test(
      'toggleSidebar remembers last panel or falls back to first available',
      () {
        final state = ConversationSidebarState<String>();

        state.toggleSidebar(
          availableOrder: const [
            ConversationSidebarPanelKind.workflow,
            ConversationSidebarPanelKind.todo,
          ],
        );
        expect(state.isOpen, isTrue);
        expect(state.activeKind, ConversationSidebarPanelKind.workflow);

        state.openPanel(ConversationSidebarPanelKind.todo);
        state.toggleSidebar(
          availableOrder: const [
            ConversationSidebarPanelKind.workflow,
            ConversationSidebarPanelKind.todo,
          ],
        );
        expect(state.isOpen, isFalse);

        state.toggleSidebar(
          availableOrder: const [
            ConversationSidebarPanelKind.workflow,
            ConversationSidebarPanelKind.todo,
          ],
        );
        expect(state.isOpen, isTrue);
        expect(state.activeKind, ConversationSidebarPanelKind.todo);

        state
          ..collapse()
          ..toggleSidebar(
            availableOrder: const [ConversationSidebarPanelKind.workflow],
          );
        expect(state.isOpen, isTrue);
        expect(state.activeKind, ConversationSidebarPanelKind.workflow);
      },
    );

    test('reconcileAvailable closes sidebar when active panel disappears', () {
      final state = ConversationSidebarState<String>()
        ..openPanel(ConversationSidebarPanelKind.todo);

      state.reconcileAvailable(const {ConversationSidebarPanelKind.workflow});

      expect(state.isOpen, isFalse);
      expect(state.activeKind, isNull);
    });
  });
}
