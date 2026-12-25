import 'dart:math' as math;

import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

/// Native-only word completion. The editor and draft remain owned by Composer.
///
/// RawAutocomplete replaces the entire field and ignores selection-only changes;
/// this adapter instead projects the skill word at the current caret. Overlay,
/// scrolling, tap regions and interaction feedback remain framework-owned.
class SkillCompletion extends StatefulWidget {
  static const optionsKey = ValueKey('skill-completion-options');

  const SkillCompletion({
    required this.controller,
    required this.scope,
    required this.focusNode,
    required this.skills,
    required this.enabled,
    required this.onChanged,
    required this.onSubmit,
    required this.builder,
    super.key,
  });

  final TextEditingController controller;
  final Object scope;
  final FocusNode focusNode;
  final List<SkillSummaryView> skills;
  final bool enabled;
  final ValueChanged<String> onChanged;
  final VoidCallback onSubmit;
  final Widget Function(VoidCallback submit) builder;

  @override
  State<SkillCompletion> createState() => _SkillCompletionState();
}

class _SkillWord {
  const _SkillWord(this.start, this.end, this.query);

  final int start;
  final int end;
  final String query;

  static _SkillWord? at(TextEditingValue value) {
    if (value.composing.isValid ||
        !value.selection.isValid ||
        !value.selection.isCollapsed) {
      return null;
    }
    final caret = value.selection.extentOffset;
    final before = value.text.substring(0, caret);
    final match = RegExp(r'(?:^|\s)\$([a-zA-Z0-9_.-]*)$').firstMatch(before);
    if (match == null) return null;
    final start = caret - match[1]!.length - 1;
    var end = caret;
    while (end < value.text.length &&
        RegExp(r'[a-zA-Z0-9_.-]').hasMatch(value.text[end])) {
      end++;
    }
    // A completed skill must be a whitespace-delimited gesture at send time.
    if (end < value.text.length && !RegExp(r'\s').hasMatch(value.text[end])) {
      return null;
    }
    return _SkillWord(start, end, match[1]!.toLowerCase());
  }
}

class _SkillCompletionState extends State<SkillCompletion> {
  final _portal = OverlayPortalController();
  TextEditingValue? _dismissed;
  int _highlight = 0;
  bool _refreshScheduled = false;

  List<SkillSummaryView> get _matches {
    if (!widget.enabled ||
        !widget.focusNode.hasFocus ||
        widget.controller.value == _dismissed) {
      return const [];
    }
    final word = _SkillWord.at(widget.controller.value);
    if (word == null) return const [];
    return widget.skills
        .where(
          (skill) =>
              skill.userInvocable &&
              skill.name.toLowerCase().contains(word.query),
        )
        .toList()
      ..sort((a, b) {
        final aPrefix = a.name.toLowerCase().startsWith(word.query);
        final bPrefix = b.name.toLowerCase().startsWith(word.query);
        if (aPrefix != bPrefix) return aPrefix ? -1 : 1;
        return a.name.compareTo(b.name);
      });
  }

  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_edited);
    widget.focusNode.addListener(_scheduleRefresh);
    _scheduleRefresh();
  }

  void _edited() {
    _highlight = 0;
    _scheduleRefresh();
  }

  void _scheduleRefresh() {
    if (_refreshScheduled) return;
    _refreshScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _refreshScheduled = false;
      if (!mounted) return;
      final matches = _matches;
      _highlight = _highlight.clamp(0, math.max(0, matches.length - 1));
      if (matches.isEmpty) {
        _portal.hide();
      } else {
        _portal.show();
      }
      setState(() {});
    });
    WidgetsBinding.instance.ensureVisualUpdate();
  }

  @override
  void didUpdateWidget(covariant SkillCompletion oldWidget) {
    super.didUpdateWidget(oldWidget);
    assert(oldWidget.controller == widget.controller);
    assert(oldWidget.focusNode == widget.focusNode);
    if (oldWidget.scope != widget.scope) {
      _dismissed = null;
      _highlight = 0;
    }
    _scheduleRefresh();
  }

  @override
  void dispose() {
    widget.controller.removeListener(_edited);
    widget.focusNode.removeListener(_scheduleRefresh);
    super.dispose();
  }

  void _dismiss() {
    _dismissed = widget.controller.value;
    _portal.hide();
    setState(() {});
  }

  bool _complete([SkillSummaryView? skill]) {
    final matches = _matches;
    final word = _SkillWord.at(widget.controller.value);
    if (matches.isEmpty || word == null) return false;
    final selectedName = skill?.name;
    if (selectedName != null &&
        !matches.any((candidate) => candidate.name == selectedName)) {
      return false;
    }
    skill ??= matches[_highlight.clamp(0, matches.length - 1)];
    final value = widget.controller.value;
    final separator = word.end == value.text.length ? ' ' : '';
    final replacement = '\$${skill.name}$separator';
    final next = value.text.replaceRange(word.start, word.end, replacement);
    final updated = TextEditingValue(
      text: next,
      selection: TextSelection.collapsed(
        offset: word.start + replacement.length,
      ),
    );
    _dismissed = updated;
    widget.controller.value = updated;
    widget.onChanged(next);
    _portal.hide();
    widget.focusNode.requestFocus();
    setState(() {});
    return true;
  }

  void _submit() {
    if (!_complete()) widget.onSubmit();
  }

  @override
  Widget build(BuildContext context) {
    final matches = _matches;
    final shortcuts = <ShortcutActivator, Intent>{};
    if (matches.isNotEmpty) {
      shortcuts.addAll(const {
        SingleActivator(LogicalKeyboardKey.arrowUp): _SkillMove(-1),
        SingleActivator(LogicalKeyboardKey.arrowDown): _SkillMove(1),
        SingleActivator(LogicalKeyboardKey.tab): _SkillAccept(),
        SingleActivator(LogicalKeyboardKey.enter): _SkillAccept(),
        SingleActivator(LogicalKeyboardKey.numpadEnter): _SkillAccept(),
        SingleActivator(LogicalKeyboardKey.escape): _SkillDismiss(),
      });
    }
    return Shortcuts(
      shortcuts: shortcuts,
      child: Actions(
        actions: {
          _SkillMove: _SkillAction<_SkillMove>(
            enabled: () => _matches.isNotEmpty,
            onInvoke: (intent) {
              final current = _matches;
              if (current.isNotEmpty) {
                setState(
                  () => _highlight = (_highlight + intent.delta).clamp(
                    0,
                    current.length - 1,
                  ),
                );
              }
              return null;
            },
          ),
          _SkillAccept: _SkillAction<_SkillAccept>(
            enabled: () => _matches.isNotEmpty,
            onInvoke: (_) {
              _complete();
              return null;
            },
          ),
          _SkillDismiss: _SkillAction<_SkillDismiss>(
            enabled: () => _matches.isNotEmpty,
            onInvoke: (_) {
              _dismiss();
              return null;
            },
          ),
        },
        child: OverlayPortal.overlayChildLayoutBuilder(
          controller: _portal,
          overlayChildBuilder: (context, info) {
            final rect = MatrixUtils.transformRect(
              info.childPaintTransform,
              Offset.zero & info.childSize,
            );
            final available = math.max(0.0, rect.top - 8);
            final width = math.min(rect.width, info.overlaySize.width);
            return Positioned(
              left: rect.left.clamp(0.0, info.overlaySize.width - width),
              bottom: math.max(0.0, info.overlaySize.height - rect.top + 4),
              width: width,
              child: TextFieldTapRegion(
                child: ExcludeFocus(
                  child: Material(
                    elevation: 6,
                    clipBehavior: Clip.antiAlias,
                    borderRadius: BorderRadius.circular(12),
                    child: ConstrainedBox(
                      constraints: BoxConstraints(
                        maxHeight: math.min(280.0, available),
                      ),
                      child: _SkillOptions(
                        skills: _matches,
                        highlight: _highlight,
                        onSelected: _complete,
                      ),
                    ),
                  ),
                ),
              ),
            );
          },
          child: widget.builder(_submit),
        ),
      ),
    );
  }
}

class _SkillOptions extends StatefulWidget {
  const _SkillOptions({
    required this.skills,
    required this.highlight,
    required this.onSelected,
  });

  final List<SkillSummaryView> skills;
  final int highlight;
  final ValueChanged<SkillSummaryView> onSelected;

  @override
  State<_SkillOptions> createState() => _SkillOptionsState();
}

class _SkillOptionsState extends State<_SkillOptions> {
  final _scroll = ScrollController();
  final _highlightKey = GlobalKey();

  @override
  void initState() {
    super.initState();
    _reveal();
  }

  @override
  void didUpdateWidget(covariant _SkillOptions oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.highlight != widget.highlight ||
        oldWidget.skills.map((s) => s.name).join('\n') !=
            widget.skills.map((s) => s.name).join('\n')) {
      _reveal();
    }
  }

  void _reveal() {
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      if (!mounted) return;
      final context = _highlightKey.currentContext;
      final target = context?.findRenderObject();
      if (target != null && _scroll.hasClients) {
        // Only move the candidate viewport, never an outer conversation scroll.
        await _scroll.position.ensureVisible(
          target,
          alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
        );
        if (!mounted || !_scroll.hasClients || !target.attached) return;
        await _scroll.position.ensureVisible(
          target,
          alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtStart,
        );
      }
    });
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Scrollbar(
    key: SkillCompletion.optionsKey,
    controller: _scroll,
    child: SingleChildScrollView(
      controller: _scroll,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (var i = 0; i < widget.skills.length; i++)
            ListTile(
              key: i == widget.highlight ? _highlightKey : null,
              selected: i == widget.highlight,
              title: Text('\$${widget.skills[i].name}'),
              subtitle: Text(
                widget.skills[i].description,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
              onTap: () => widget.onSelected(widget.skills[i]),
            ),
        ],
      ),
    ),
  );
}

class _SkillMove extends Intent {
  const _SkillMove(this.delta);
  final int delta;
}

class _SkillAction<T extends Intent> extends CallbackAction<T> {
  _SkillAction({required this.enabled, required super.onInvoke});

  final bool Function() enabled;

  @override
  bool isEnabled(T intent) => enabled();
}

class _SkillAccept extends Intent {
  const _SkillAccept();
}

class _SkillDismiss extends Intent {
  const _SkillDismiss();
}
