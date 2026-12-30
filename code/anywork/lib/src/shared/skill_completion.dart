import 'dart:math' as math;

import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../l10n/studio_l10n.dart';
import 'session_reference_widgets.dart';

/// Builds a catalog consumer in a stable position, borrowing its observation
/// only while the editor requests it. The editor never owns a catalog copy.
typedef SkillCatalogBuilder = Widget Function(
  bool observing,
  Widget Function(List<SkillSummaryView>) builder,
);

/// Shared session completion and Native skill completion. Composer owns the draft.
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
    required this.child,
    this.catalogBuilder,
    this.sessionCatalogBuilder,
    this.onSessionSelected,
    this.acceptSessionReference,
    super.key,
  });

  final TextEditingController controller;
  final Object? scope;
  final FocusNode focusNode;
  final List<SkillSummaryView> skills;
  final bool enabled;
  final ValueChanged<String> onChanged;
  final Widget child;
  final SkillCatalogBuilder? catalogBuilder;
  final SessionReferenceCatalogBuilder? sessionCatalogBuilder;
  final ValueChanged<SessionReference>? onSessionSelected;
  final bool Function(SessionReference)? acceptSessionReference;

  @override
  State<SkillCompletion> createState() => _SkillCompletionState();
}

class _SkillWord {
  const _SkillWord(this.start, this.end, this.query, {this.session = false});

  final int start;
  final int end;
  final String query;
  final bool session;

  static _SkillWord? at(TextEditingValue value) {
    if (value.composing.isValid ||
        !value.selection.isValid ||
        !value.selection.isCollapsed) {
      return null;
    }
    final caret = value.selection.extentOffset;
    final before = value.text.substring(0, caret);
    // A trigger starts a whitespace-delimited word, never the @ in an email.
    final sessionMatch = RegExp(r'(?:^|\s)@([^\s@]*)$').firstMatch(before);
    if (sessionMatch != null) {
      final start = caret - sessionMatch[1]!.length - 1;
      var end = caret;
      while (end < value.text.length &&
          !RegExp(r'\s').hasMatch(value.text[end])) {
        end++;
      }
      return _SkillWord(
        start,
        end,
        sessionMatch[1]!.toLowerCase(),
        session: true,
      );
    }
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

  bool get _observing =>
      widget.enabled &&
      widget.focusNode.hasFocus &&
      widget.controller.value != _dismissed &&
      _SkillWord.at(widget.controller.value) != null;

  bool get _sessionObserving =>
      _observing &&
      widget.onSessionSelected != null &&
      _SkillWord.at(widget.controller.value)?.session == true;

  bool get _skillObserving =>
      widget.scope != null &&
      _observing &&
      _SkillWord.at(widget.controller.value)?.session == false;

  List<SkillSummaryView> _matches(List<SkillSummaryView> skills) {
    if (!_skillObserving) return const [];
    final word = _SkillWord.at(widget.controller.value)!;
    return skills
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
      _dismissed = _SkillWord.at(widget.controller.value)?.session == true
          ? widget.controller.value
          : null;
      _highlight = 0;
    }
  }

  @override
  void dispose() {
    widget.controller.removeListener(_edited);
    widget.focusNode.removeListener(_scheduleRefresh);
    super.dispose();
  }

  void _dismiss() {
    _dismissed = widget.controller.value;
    _schedulePortal(false);
    setState(() {});
  }

  bool _complete(List<SkillSummaryView> skills, [SkillSummaryView? skill]) {
    final matches = _matches(skills);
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
    _schedulePortal(false);
    widget.focusNode.requestFocus();
    setState(() {});
    return true;
  }

  int _portalRevision = 0;

  void _schedulePortal(bool show) {
    final revision = ++_portalRevision;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || revision != _portalRevision) return;
      final shouldShow = show && _observing;
      if (_portal.isShowing == shouldShow) return;
      if (shouldShow) {
        _portal.show();
      } else {
        _portal.hide();
      }
    });
    WidgetsBinding.instance.ensureVisualUpdate();
  }

  @override
  Widget build(BuildContext context) {
    Widget withSkills(SessionReferenceOptions options) {
      final catalogBuilder = widget.catalogBuilder;
      if (catalogBuilder != null) {
        return catalogBuilder(
          _skillObserving,
          (skills) => _buildCompletion(skills, options),
        );
      }
      return _buildCompletion(widget.skills, options);
    }

    final catalogBuilder = widget.sessionCatalogBuilder;
    return catalogBuilder == null
        ? withSkills(const SessionReferenceOptions())
        : catalogBuilder(
            _sessionObserving
                ? _SkillWord.at(widget.controller.value)!.query
                : null,
            withSkills,
          );
  }

  SessionReferenceOptions? _activeSessionOptions;

  bool _completeSession(
    SessionReferenceCandidate candidate,
    TextEditingValue expectedValue,
    Object? expectedScope,
    SessionReferenceOptions expectedOptions,
  ) {
    if (widget.controller.value != expectedValue ||
        widget.scope != expectedScope ||
        !identical(_activeSessionOptions, expectedOptions)) {
      return false;
    }
    if (!_sessionObserving ||
        !(widget.acceptSessionReference?.call(candidate.reference) ?? true)) {
      return false;
    }
    final word = _SkillWord.at(widget.controller.value)!;
    final value = widget.controller.value;
    final next = value.text.replaceRange(word.start, word.end, '');
    final updated = TextEditingValue(
      text: next,
      selection: TextSelection.collapsed(offset: word.start),
    );
    // Publish the explicit structured gesture, separately from its display text.
    widget.onSessionSelected!(candidate.reference);
    _dismissed = updated;
    widget.controller.value = updated;
    widget.onChanged(next);
    _schedulePortal(false);
    widget.focusNode.requestFocus();
    setState(() {});
    return true;
  }

  Widget _buildCompletion(
    List<SkillSummaryView> skills,
    SessionReferenceOptions options,
  ) {
    _activeSessionOptions = options;
    final expectedValue = widget.controller.value;
    final expectedScope = widget.scope;
    bool selectSession(SessionReferenceCandidate candidate) =>
        _completeSession(candidate, expectedValue, expectedScope, options);
    final matches = _matches(skills);
    final sessions = _sessionObserving
        ? options.candidates
        : const <SessionReferenceCandidate>[];
    final count = _sessionObserving ? sessions.length : matches.length;
    final show = _sessionObserving || matches.isNotEmpty;
    _highlight = _highlight.clamp(0, math.max(0, count - 1));
    _schedulePortal(_observing && show);
    final shortcuts = <ShortcutActivator, Intent>{};
    if (_sessionObserving || _skillObserving) {
      shortcuts[const SingleActivator(LogicalKeyboardKey.escape)] =
          const _SkillDismiss();
    }
    if (count > 0) {
      shortcuts.addAll(const {
        SingleActivator(LogicalKeyboardKey.arrowUp): _SkillMove(-1),
        SingleActivator(LogicalKeyboardKey.arrowDown): _SkillMove(1),
        SingleActivator(LogicalKeyboardKey.tab): _SkillAccept(),
      });
    }
    return Shortcuts(
      shortcuts: shortcuts,
      child: Actions(
        actions: {
          _SkillMove: _SkillAction<_SkillMove>(
            enabled: () => _sessionObserving
                ? sessions.isNotEmpty
                : _matches(skills).isNotEmpty,
            onInvoke: (intent) {
              final length = _sessionObserving
                  ? sessions.length
                  : _matches(skills).length;
              if (length > 0) {
                setState(
                  () => _highlight = (_highlight + intent.delta).clamp(
                    0,
                    length - 1,
                  ),
                );
              }
              return null;
            },
          ),
          _SkillAccept: _SkillAction<_SkillAccept>(
            enabled: () => _sessionObserving
                ? sessions.isNotEmpty
                : _matches(skills).isNotEmpty,
            onInvoke: (_) {
              if (_sessionObserving && sessions.isNotEmpty) {
                selectSession(
                  sessions[_highlight.clamp(0, sessions.length - 1)],
                );
              } else {
                _complete(skills);
              }
              return null;
            },
          ),
          _SkillDismiss: _SkillAction<_SkillDismiss>(
            enabled: () => _sessionObserving || _skillObserving,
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
                      child: _sessionObserving
                          ? _SessionOptions(
                              options: options,
                              highlight: _highlight,
                              onSelected: selectSession,
                            )
                          : _SkillOptions(
                              skills: _matches(skills),
                              highlight: _highlight,
                              onSelected: (skill) => _complete(skills, skill),
                            ),
                    ),
                  ),
                ),
              ),
            );
          },
          child: widget.child,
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
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) => Scrollbar(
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
                title: Text(
                  '\$${widget.skills[i].name}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                contentPadding: const EdgeInsets.symmetric(horizontal: 8),
                trailing: i == widget.highlight && constraints.maxWidth >= 64
                    ? ConstrainedBox(
                        constraints: BoxConstraints(
                          maxWidth: (constraints.maxWidth - 16) / 3,
                        ),
                        child: FittedBox(
                          fit: BoxFit.scaleDown,
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              border: Border.fromBorderSide(
                                BorderSide(
                                  color: Theme.of(context)
                                      .colorScheme
                                      .outlineVariant,
                                ),
                              ),
                              borderRadius: const BorderRadius.all(
                                Radius.circular(4),
                              ),
                            ),
                            child: const Padding(
                              padding: EdgeInsets.symmetric(
                                horizontal: 5,
                                vertical: 2,
                              ),
                              child: Text('Tab'),
                            ),
                          ),
                        ),
                      )
                    : null,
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

class _SessionOptions extends StatelessWidget {
  const _SessionOptions({
    required this.options,
    required this.highlight,
    required this.onSelected,
  });
  final SessionReferenceOptions options;
  final int highlight;
  final ValueChanged<SessionReferenceCandidate> onSelected;

  @override
  Widget build(BuildContext context) {
    final material = MaterialLocalizations.of(context);
    return SingleChildScrollView(
      key: const ValueKey('session-reference-options'),
      primary: false,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (options.groupLabel case final label?)
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 10, 16, 4),
              child: Align(
                alignment: AlignmentDirectional.centerStart,
                child: Text(
                  label,
                  style: Theme.of(context).textTheme.labelMedium,
                ),
              ),
            ),
          if (options.loading) const LinearProgressIndicator(),
          for (var i = 0; i < options.candidates.length; i++)
            _SessionOption(
              key: ValueKey(options.candidates[i].reference.threadId),
              candidate: options.candidates[i],
              selected: i == highlight,
              onTap: () => onSelected(options.candidates[i]),
            ),
          if (!options.loading &&
              options.error == null &&
              options.candidates.isEmpty)
            Padding(
              padding: const EdgeInsets.all(16),
              child: Text(context.l10n.sessionReferenceNoMatches),
            ),
          if (options.error case final error?)
            ListTile(
              title: Text(
                '$error',
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
              trailing: IconButton(
                tooltip: context.l10n.sidebarRetry,
                onPressed: options.onRetry,
                icon: const Icon(Icons.refresh),
              ),
            ),
          if (options.onPrevious != null || options.onNext != null)
            Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                IconButton(
                  key: const ValueKey('session-reference-previous'),
                  tooltip: material.previousPageTooltip,
                  onPressed: options.onPrevious,
                  icon: const Icon(Icons.chevron_left),
                ),
                IconButton(
                  key: const ValueKey('session-reference-next'),
                  tooltip: material.nextPageTooltip,
                  onPressed: options.onNext,
                  icon: const Icon(Icons.chevron_right),
                ),
              ],
            ),
        ],
      ),
    );
  }
}

class _SessionOption extends StatefulWidget {
  const _SessionOption({
    required this.candidate,
    required this.selected,
    required this.onTap,
    super.key,
  });
  final SessionReferenceCandidate candidate;
  final bool selected;
  final VoidCallback onTap;
  @override
  State<_SessionOption> createState() => _SessionOptionState();
}

class _SessionOptionState extends State<_SessionOption> {
  final _tile = GlobalKey();

  void _reveal() {
    if (!widget.selected) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !widget.selected) return;
      final target = _tile.currentContext?.findRenderObject();
      final scroll = Scrollable.maybeOf(context);
      if (target != null && scroll != null) {
        scroll.position.ensureVisible(
          target,
          alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
        );
        scroll.position.ensureVisible(
          target,
          alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtStart,
        );
      }
    });
  }

  @override
  void initState() {
    super.initState();
    _reveal();
  }

  @override
  void didUpdateWidget(covariant _SessionOption oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.selected != widget.selected) _reveal();
  }

  @override
  Widget build(BuildContext context) {
    final candidate = widget.candidate;
    final material = MaterialLocalizations.of(context);
    final local = candidate.updatedAt.toLocal();
    final date = material.formatShortDate(local);
    final time = material.formatTimeOfDay(TimeOfDay.fromDateTime(local));
    return Tooltip(
      message:
          '${candidate.reference.title}\n${candidate.projectName} · $date $time',
      child: ListTile(
        key: _tile,
        selected: widget.selected,
        leading: const Icon(Icons.forum_outlined, size: 18),
        title: Text(
          candidate.reference.title,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
        ),
        subtitle: Text(
          '${candidate.projectName} · $date $time',
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
        ),
        trailing: widget.selected ? const Text('Tab') : null,
        onTap: widget.onTap,
      ),
    );
  }
}
