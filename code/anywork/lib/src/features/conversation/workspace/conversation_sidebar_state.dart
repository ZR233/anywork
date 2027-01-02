/// 统一右侧边栏的面板种类。
enum ConversationSidebarPanelKind {
  workflow,
  plan,
  planHistory,
  agentInfo,
  file,
  todo,
}

/// 统一右侧边栏的宽度/覆盖呈现模式。
enum ConversationSidebarLayoutMode { split, expanded }

typedef _SidebarSelection = ({ConversationSidebarPanelKind kind, bool open});

enum _PendingPlanSelection { automatic, userControlled }

/// 单个会话线程的右侧边栏局部 UI 状态，不持有或改写业务事实。
///
/// 窗口宽度变化只影响实际呈现（窄窗自动转为浮层或全宽），不会覆盖用户的
/// 收起、面板切换与宽屏分栏/全宽选择。
class ConversationSidebarState<F> {
  bool _open = false;
  bool showingAgentList = false;
  ConversationSidebarPanelKind? _activeKind;
  final Map<ConversationSidebarPanelKind, ConversationSidebarLayoutMode>
  _modeByKind = {};
  Object? _planIdentity;
  Object? _lastPendingPlanIdentity;
  _PendingPlanSelection? _pendingPlanSelection;
  F? _file;
  final Map<ConversationSidebarPanelKind, _SidebarSelection> _returnOnClose =
      {};

  bool get isOpen => _open && _activeKind != null;
  ConversationSidebarPanelKind? get activeKind => _activeKind;
  F? get file => _file;

  bool isPanelOpen(ConversationSidebarPanelKind kind) =>
      isOpen && _activeKind == kind;

  ConversationSidebarLayoutMode layoutModeFor(
    ConversationSidebarPanelKind kind, {
    ConversationSidebarLayoutMode defaultMode =
        ConversationSidebarLayoutMode.split,
  }) => _modeByKind[kind] ?? defaultMode;

  /// 按交互去重，不因投影暂时清空而忘记已展示的交互。
  /// 只有自动打开的计划借用临时页签返回路径；主动切回时允许继续阅读。
  void observePlan({required Object? identity, required bool pending}) {
    const plan = ConversationSidebarPanelKind.plan;
    final changed = _planIdentity != identity;
    _planIdentity = identity;
    if (pending && identity != null) {
      if (identity != _lastPendingPlanIdentity) {
        _lastPendingPlanIdentity = identity;
        openTemporaryPanel(plan);
        _pendingPlanSelection = _PendingPlanSelection.automatic;
      }
      _pendingPlanSelection ??= _PendingPlanSelection.userControlled;
      return;
    }

    final selection = _pendingPlanSelection;
    _pendingPlanSelection = null;
    if (selection != null) {
      if (selection == _PendingPlanSelection.automatic ||
          !isPanelOpen(plan) ||
          identity == null) {
        closeTemporaryPanel(plan);
      }
      return;
    }
    if (!changed) return;
    _modeByKind.remove(plan);
    if (_activeKind == plan) {
      _open = false;
      if (identity == null) _activeKind = null;
    }
    if (identity == null) {
      _returnOnClose.removeWhere((_, selection) => selection.kind == plan);
    }
  }

  void togglePanel(
    ConversationSidebarPanelKind kind, {
    ConversationSidebarLayoutMode? defaultMode,
  }) {
    if (isPanelOpen(kind)) {
      collapse();
    } else {
      openPanel(kind, defaultMode: defaultMode);
    }
  }

  void toggleSidebar({
    required List<ConversationSidebarPanelKind> availableOrder,
  }) {
    if (isOpen) {
      collapse();
    } else {
      expand(availableOrder: availableOrder);
    }
  }

  void collapse() {
    _open = false;
  }

  void expand({List<ConversationSidebarPanelKind> availableOrder = const []}) {
    final remembered = _activeKind;
    if (remembered != null &&
        (availableOrder.isEmpty || availableOrder.contains(remembered))) {
      openPanel(remembered);
    } else if (availableOrder.isNotEmpty) {
      openPanel(availableOrder.first);
    }
  }

  void openPanel(
    ConversationSidebarPanelKind kind, {
    ConversationSidebarLayoutMode? defaultMode,
  }) {
    if (kind == ConversationSidebarPanelKind.plan &&
        _pendingPlanSelection != null &&
        !isPanelOpen(kind)) {
      _pendingPlanSelection = _PendingPlanSelection.userControlled;
      _returnOnClose.remove(kind);
    }
    _activeKind = kind;
    _open = true;
    if (defaultMode != null && !_modeByKind.containsKey(kind)) {
      _modeByKind[kind] = defaultMode;
    }
  }

  void openFile(F file) {
    _file = file;
    openTemporaryPanel(ConversationSidebarPanelKind.file);
  }

  void closeFile({Iterable<ConversationSidebarPanelKind>? remainingAvailable}) {
    _file = null;
    closeTemporaryPanel(
      ConversationSidebarPanelKind.file,
      remainingAvailable: remainingAvailable,
    );
  }

  /// Open a newly selected document with the default split layout.
  void openTemporaryPanel(ConversationSidebarPanelKind kind) {
    final active = _activeKind;
    if (active == null) {
      _returnOnClose.remove(kind);
    } else if (active != kind) {
      var predecessor = active;
      var target = _returnOnClose[predecessor];
      while (target != null && target.kind != kind) {
        predecessor = target.kind;
        target = _returnOnClose[predecessor];
      }
      // Move a reopened tab ahead of the active tab without leaving a cycle.
      if (target != null) {
        _setReturnSelection(
          predecessor,
          _returnOnClose[kind],
          open: target.open,
        );
      }
      _returnOnClose[kind] = (kind: active, open: isOpen);
    }
    _modeByKind.remove(kind);
    _activeKind = kind;
    _open = true;
  }

  /// Omitting [remainingAvailable] keeps the last reconciled return route,
  /// such as when releasing the page's documents during navigation.
  void closeTemporaryPanel(
    ConversationSidebarPanelKind kind, {
    Iterable<ConversationSidebarPanelKind>? remainingAvailable,
  }) {
    _modeByKind.remove(kind);
    final previous = _returnOnClose.remove(kind);
    final fallback =
        previous != null &&
            (remainingAvailable?.contains(previous.kind) ?? true)
        ? previous
        : null;
    // Keep tabs that were opened from this tab connected to its fallback.
    for (final entry in _returnOnClose.entries.toList()) {
      if (entry.value.kind == kind) {
        _setReturnSelection(entry.key, fallback, open: entry.value.open);
      }
    }
    if (_activeKind != kind) return;
    _activeKind = fallback?.kind;
    _open = _open && (fallback?.open ?? false);
  }

  void toggleLayoutMode(
    ConversationSidebarPanelKind kind, {
    ConversationSidebarLayoutMode defaultMode =
        ConversationSidebarLayoutMode.split,
  }) {
    final current = layoutModeFor(kind, defaultMode: defaultMode);
    _modeByKind[kind] = current == ConversationSidebarLayoutMode.expanded
        ? ConversationSidebarLayoutMode.split
        : ConversationSidebarLayoutMode.expanded;
  }

  /// 当可用面板集合变化且当前选中面板已消失时，收敛为收起态，避免空白边栏。
  void reconcileAvailable(Set<ConversationSidebarPanelKind> available) {
    _returnOnClose.removeWhere(
      (kind, target) =>
          !available.contains(kind) || !available.contains(target.kind),
    );
    if (_activeKind != null && !available.contains(_activeKind)) {
      _open = false;
      _activeKind = null;
    }
  }

  void _setReturnSelection(
    ConversationSidebarPanelKind kind,
    _SidebarSelection? target, {
    required bool open,
  }) {
    if (target == null) {
      _returnOnClose.remove(kind);
    } else {
      _returnOnClose[kind] = (kind: target.kind, open: open && target.open);
    }
  }
}
