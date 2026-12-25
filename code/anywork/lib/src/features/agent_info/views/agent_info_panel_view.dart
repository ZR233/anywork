import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/app_localizations.dart';
import '../../../shared/studio_code_block.dart';
import '../../../shared/resource_labels.dart';
import '../../../shared/studio_driver_keys.dart';
import '../../../shared/studio_markdown.dart';
import '../../conversation/timeline/tools/support/run_code_detail_body.dart';
import '../../conversation/timeline/widgets/timeline_activity_clock.dart';
import '../../conversation/timeline/widgets/timeline_activity_row.dart';
import '../models/agent_info_view_data.dart';

extension _AgentInfoLocalizationsX on BuildContext {
  AppLocalizations get l10n => AppLocalizations.of(this);
}

/// Read-only, backend-independent agent details panel.
class AgentInfoPanelView extends StatefulWidget {
  const AgentInfoPanelView({
    this.data,
    this.mcpLabels = const {},
    this.errorMessage,
    this.onRefresh,
    this.onRetry,
    this.onStop,
    this.stopInProgress = false,
    this.initiallyShowSources = false,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.backgroundTasks = const [],
    this.initiallyExpandBackgroundTasks = false,
    this.runningChildThreads = const [],
    this.onSelectChildThread,
    this.now,
    this.costDetails,
    super.key,
  });

  final AgentInfoViewData? data;
  final Map<String, List<ResourceLabel>> mcpLabels;
  final String? errorMessage;
  final VoidCallback? onRefresh;
  final VoidCallback? onRetry;
  final VoidCallback? onStop;
  final bool stopInProgress;
  final bool initiallyShowSources;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final Widget Function(BuildContext context, String url)? imageBuilder;
  final List<AgentBackgroundTaskViewData> backgroundTasks;
  final bool initiallyExpandBackgroundTasks;
  final List<AgentRunningChildThreadViewData> runningChildThreads;
  final ValueChanged<String>? onSelectChildThread;
  final DateTime Function()? now;
  final Widget? costDetails;

  @override
  State<AgentInfoPanelView> createState() => _AgentInfoPanelViewState();
}

class _AgentInfoPanelViewState extends State<AgentInfoPanelView> {
  late bool _showSources = widget.initiallyShowSources;
  bool _searchOpen = false;
  bool _rawPrompt = false;
  bool _copied = false;
  Timer? _copyFeedback;
  String _query = '';
  final _searchController = TextEditingController();

  @override
  void didUpdateWidget(covariant AgentInfoPanelView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.initiallyShowSources != oldWidget.initiallyShowSources) {
      _showSources = widget.initiallyShowSources;
    }
    if (widget.data?.prompt.content.isEmpty == true) {
      _searchOpen = false;
      _query = '';
      _searchController.clear();
    }
  }

  @override
  void dispose() {
    _copyFeedback?.cancel();
    _searchController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final data = widget.data;
    return Material(
      key: StudioDriverKeys.agentInfoPanel,
      color: context.colors.surface,
      child: SelectionArea(
        child: Theme(
          data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
          child: CustomScrollView(
            slivers: [
              SliverPadding(
                padding: const EdgeInsets.all(16),
                sliver: SliverList.list(
                  children: [
                    if (data != null) ...[
                      _identityHeader(context, data),
                      const SizedBox(height: 16),
                    ],
                    if (widget.errorMessage case final error?)
                      _errorCard(context, error)
                    else if (data == null)
                      LinearProgressIndicator(
                        semanticsLabel: context.l10n.workspaceLoading,
                      ),
                    if (data?.isLoading == true) ...[
                      const LinearProgressIndicator(),
                      const SizedBox(height: 12),
                    ],
                    if (data?.errorMessage case final error?) ...[
                      _errorCard(context, error),
                      const SizedBox(height: 12),
                    ],
                    if (data != null) ...[
                      _configurationGrid(context, data),
                      const SizedBox(height: 18),
                    ],
                    ?widget.costDetails,
                    if (widget.runningChildThreads.isNotEmpty) ...[
                      _runningChildThreadsSection(context),
                      const SizedBox(height: 12),
                    ],
                    if (widget.backgroundTasks.isNotEmpty) ...[
                      _backgroundTasksSection(context),
                      const SizedBox(height: 12),
                    ],
                    if (data != null) ...[
                      _promptSection(context, data),
                      const SizedBox(height: 12),
                    ],
                    if (data is NativeAgentInfoViewData)
                      _nativeDetails(context, data),
                    if (data is AcpAgentInfoViewData)
                      _acpDetails(context, data),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _identityHeader(BuildContext context, AgentInfoViewData data) {
    final l10n = context.l10n;
    final roleName = data is NativeAgentInfoViewData
        ? data.roleDisplayName ?? data.role
        : data.role;
    final role = roleName.isEmpty || roleName == 'root'
        ? (data.isChild ? l10n.agentInfoChild : l10n.agentInfoRoot)
        : roleName;
    final facts = switch (data) {
      NativeAgentInfoViewData() => [
        ?_fact(context, l10n.agentInfoSource, data.agentSource),
        ?_fact(context, l10n.agentInfoScope, data.agentScope),
        ?_fact(
          context,
          l10n.agentInfoRevision,
          data.agentRevision,
          monospace: true,
        ),
      ],
      AcpAgentInfoViewData() => [
        ?_fact(
          context,
          l10n.agentInfoServiceKind,
          data.serviceKind,
          monospace: true,
        ),
        ?_fact(
          context,
          l10n.agentInfoPeerSession,
          data.peerSessionId,
          monospace: true,
        ),
      ],
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(
              child: Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(
                    data.name,
                    style: context.text.titleMedium?.copyWith(
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  _chip(
                    context,
                    data is NativeAgentInfoViewData ? 'Native' : 'ACP',
                  ),
                  if (!_sameLabel(role, data.name)) _chip(context, role),
                  _statusChip(context, data),
                ],
              ),
            ),
            if (widget.onRefresh != null)
              IconButton(
                key: StudioDriverKeys.agentInfoRefreshButton,
                tooltip: l10n.agentInfoRefresh,
                onPressed: widget.onRefresh,
                icon: const Icon(Icons.refresh),
              ),
            if (widget.onStop != null)
              IconButton(
                key: StudioDriverKeys.agentInfoStopButton,
                tooltip: widget.stopInProgress
                    ? l10n.composerStopping
                    : l10n.composerStop,
                onPressed: widget.stopInProgress ? null : widget.onStop,
                icon: widget.stopInProgress
                    ? const SizedBox(
                        width: 18,
                        height: 18,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.stop),
              ),
          ],
        ),
        if (facts.isNotEmpty) ...[
          const SizedBox(height: 8),
          Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 5,
            children: facts,
          ),
        ],
      ],
    );
  }

  Widget _statusChip(BuildContext context, AgentInfoViewData data) {
    final colors = context.colors;
    final dot = data.isLive
        ? context.statusColors.success
        : colors.onSurfaceVariant;
    return _chip(
      context,
      data.status,
      leading: Container(
        width: 7,
        height: 7,
        decoration: BoxDecoration(color: dot, shape: BoxShape.circle),
      ),
    );
  }

  Widget _configurationGrid(BuildContext context, AgentInfoViewData data) {
    final l10n = context.l10n;
    final Widget model;
    final Widget effort;
    final List<(String, String)> metrics;
    switch (data) {
      case NativeAgentInfoViewData():
        final reason = data.modelUnavailableReason;
        final primaryModel = data.modelName ?? data.modelId;
        final modelName =
            primaryModel ??
            (reason == null
                ? l10n.agentInfoUnavailable
                : l10n.agentInfoModelUnavailable);
        model = _infoCard(
          context,
          l10n.agentInfoModel,
          modelName,
          badges: [
            if (!_sameLabel(data.modelId, modelName)) ?data.modelId,
            ?data.account,
            if (data.modelRouteFrozen) l10n.agentInfoRouteFrozen,
            if (reason != null && primaryModel != null)
              l10n.agentInfoModelUnavailable,
          ],
          details: [
            if (data.latestRuntimeModelId case final latest?
                when !_sameLabel(latest, data.modelId ?? modelName))
              Wrap(
                spacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  _metricLabel(context, l10n.agentInfoLatestRun),
                  Text(latest, style: context.text.bodySmall),
                ],
              ),
            if (reason != null &&
                !_sameLabel(reason, l10n.agentInfoUnavailable) &&
                !_sameLabel(reason, l10n.agentInfoModelUnavailable))
              Text(reason, style: context.text.bodySmall),
          ],
        );
        effort = _infoCard(
          context,
          l10n.agentInfoEffort,
          data.effort ?? l10n.agentInfoNotSpecified,
          badges: [?data.serviceTier],
        );
        metrics = [
          (l10n.agentInfoMode, data.mode ?? l10n.agentInfoUnavailable),
          (
            l10n.agentInfoContextWindow,
            data.contextWindow == null
                ? l10n.agentInfoUnavailable
                : _count(data.contextWindow!),
          ),
          (
            l10n.agentInfoAutoCompact,
            data.autoCompactLimit == null
                ? l10n.agentInfoUnavailable
                : _count(data.autoCompactLimit!),
          ),
          if (data.maxContextWindow case final maximum?
              when maximum != data.contextWindow)
            (l10n.agentInfoMaximum, _count(maximum)),
        ];
      case AcpAgentInfoViewData():
        final modelName =
            data.modelName ?? data.modelId ?? l10n.agentInfoNotReported;
        model = _infoCard(
          context,
          l10n.agentInfoModel,
          modelName,
          badges: [
            if (!_sameLabel(data.modelId, modelName)) ?data.modelId,
            if (!_sameLabel(data.account, data.name)) ?data.account,
          ],
        );
        effort = _infoCard(
          context,
          l10n.agentInfoEffort,
          data.thoughtLevel ?? l10n.agentInfoNotReported,
        );
        final used = data.contextUsed;
        final size = data.contextSize;
        metrics = [
          (l10n.agentInfoHostMode, data.hostMode ?? l10n.agentInfoNotReported),
          (l10n.agentInfoPeerMode, data.peerMode ?? l10n.agentInfoNotReported),
          (
            l10n.agentInfoContextUsage,
            switch ((used, size)) {
              (final used?, final size?) => '${_count(used)} / ${_count(size)}',
              (final used?, null) => _count(used),
              (null, final size?) => '— / ${_count(size)}',
              _ => l10n.agentInfoNotReported,
            },
          ),
        ];
    }
    return LayoutBuilder(
      builder: (context, constraints) {
        // The panel has 16 px of padding on each side.
        final wide = constraints.maxWidth >= 388;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            if (wide)
              IntrinsicHeight(
                child: Row(
                  spacing: 8,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Expanded(child: model),
                    Expanded(child: effort),
                  ],
                ),
              )
            else ...[
              model,
              effort,
            ],
            _outlinedCard(
              context,
              Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 8,
                children: [
                  Text(
                    l10n.agentInfoModeAndContext,
                    style: context.text.titleSmall,
                  ),
                  if (wide)
                    Table(
                      children: [
                        TableRow(
                          children: [
                            for (final (label, _) in metrics)
                              TableCell(
                                verticalAlignment:
                                    TableCellVerticalAlignment.bottom,
                                child: Padding(
                                  padding: const EdgeInsets.only(
                                    right: 8,
                                    bottom: 3,
                                  ),
                                  child: _metricLabel(context, label),
                                ),
                              ),
                          ],
                        ),
                        TableRow(
                          children: [
                            for (final (_, value) in metrics)
                              Padding(
                                padding: const EdgeInsets.only(right: 8),
                                child: _metricValue(context, value),
                              ),
                          ],
                        ),
                      ],
                    )
                  else
                    Column(
                      spacing: 8,
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        for (final (label, value) in metrics)
                          _metric(context, label, value),
                      ],
                    ),
                ],
              ),
            ),
          ],
        );
      },
    );
  }

  Widget _promptSection(BuildContext context, AgentInfoViewData data) {
    final l10n = context.l10n;
    final prompt = data.prompt;
    final hasContent = prompt.content.isNotEmpty;
    final blocks = hasContent
        ? prompt.trustedBlocks
        : const <AgentPromptBlockViewData>[];
    final showSources = _showSources && blocks.isNotEmpty;
    final searching = _query.isNotEmpty;
    final hash = data is NativeAgentInfoViewData ? data.contentHash : null;
    final tags = [
      if (hasContent)
        l10n.agentInfoCharacterCount(prompt.charCount ?? prompt.content.length),
      if (hash != null && hash.isNotEmpty)
        '${l10n.agentInfoHash} ${hash.length > 10 ? hash.substring(0, 10) : hash}',
      if (prompt.origin case final origin? when origin != data.status) origin,
      if (data is AcpAgentInfoViewData) ...[
        ?data.instructionDelivery,
        ?data.instructionState,
      ],
    ];
    final heading = Wrap(
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 6,
      runSpacing: 4,
      children: [
        Text(
          data is AcpAgentInfoViewData
              ? l10n.agentInfoHostInstructions
              : l10n.agentInfoPrompt,
          style: context.text.titleSmall?.copyWith(fontWeight: FontWeight.w700),
        ),
        for (final tag in tags) _chip(context, tag),
      ],
    );
    final actions = hasContent ? _promptActions(context, prompt.content) : null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        if (blocks.isEmpty && actions != null)
          Row(
            spacing: 8,
            children: [
              Expanded(child: heading),
              actions,
            ],
          )
        else
          heading,
        if (blocks.isNotEmpty)
          Wrap(
            alignment: WrapAlignment.spaceBetween,
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 8,
            runSpacing: 6,
            children: [
              SegmentedButton<bool>(
                key: StudioDriverKeys.agentInfoPromptViewToggle,
                style: ButtonStyle(
                  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  visualDensity: VisualDensity.compact,
                  minimumSize: const WidgetStatePropertyAll(Size(0, 32)),
                  padding: const WidgetStatePropertyAll(
                    EdgeInsets.symmetric(horizontal: 12, vertical: 6),
                  ),
                  textStyle: WidgetStatePropertyAll(context.text.labelMedium),
                ),
                segments: [
                  ButtonSegment(
                    value: false,
                    label: _segmentLabel(l10n.agentInfoMerged),
                  ),
                  ButtonSegment(
                    value: true,
                    label: _segmentLabel(l10n.agentInfoSources(blocks.length)),
                  ),
                ],
                selected: {showSources},
                onSelectionChanged: (value) =>
                    setState(() => _showSources = value.first),
                showSelectedIcon: false,
              ),
              ?actions,
            ],
          ),
        if (hasContent && _searchOpen)
          TextField(
            key: StudioDriverKeys.agentInfoSearchField,
            controller: _searchController,
            onChanged: (value) => setState(() => _query = value),
            decoration: InputDecoration(
              isDense: true,
              hintText: l10n.agentInfoSearch,
              prefixIcon: const Icon(Icons.search, size: 18),
              suffix: searching
                  ? _chip(
                      context,
                      l10n.agentInfoMatches(
                        showSources
                            ? blocks.fold(
                                0,
                                (count, block) =>
                                    count + _matchCount(block.content),
                              )
                            : _matchCount(prompt.content),
                      ),
                    )
                  : null,
            ),
          ),
        if (showSources)
          for (final (index, block) in blocks.indexed)
            _sourceBlock(
              context,
              'trusted-$index',
              block,
              raw: _rawPrompt || searching,
              query: _query,
            )
        else
          _promptReader(context, prompt),
      ],
    );
  }

  Widget _segmentLabel(String label) => ConstrainedBox(
    constraints: const BoxConstraints(minWidth: 60),
    child: Text(
      label,
      textAlign: TextAlign.center,
      maxLines: 1,
      softWrap: false,
      overflow: TextOverflow.visible,
    ),
  );

  Widget _promptActions(BuildContext context, String content) {
    final l10n = context.l10n;
    final searching = _query.isNotEmpty;
    final raw = searching || _rawPrompt;
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        _actionButton(
          context,
          key: StudioDriverKeys.agentInfoSearchToggle,
          tooltip: l10n.agentInfoSearch,
          isSelected: _searchOpen,
          onPressed: () => setState(() {
            _searchOpen = !_searchOpen;
            if (!_searchOpen) {
              _query = '';
              _searchController.clear();
            }
          }),
          icon: Icons.search,
        ),
        _actionButton(
          context,
          key: StudioDriverKeys.agentInfoRawPromptToggle,
          tooltip: searching || !_rawPrompt
              ? l10n.agentInfoShowRaw
              : l10n.agentInfoShowMarkdown,
          isSelected: raw,
          onPressed: searching
              ? null
              : () => setState(() => _rawPrompt = !_rawPrompt),
          icon: raw ? Icons.article_outlined : Icons.code,
        ),
        _actionButton(
          context,
          key: StudioDriverKeys.agentInfoCopyPromptButton,
          tooltip: _copied ? l10n.agentInfoCopied : l10n.agentInfoCopy,
          onPressed: () => _copy(content),
          icon: _copied ? Icons.check : Icons.content_copy,
          iconSize: 16,
        ),
      ],
    );
  }

  Widget _actionButton(
    BuildContext context, {
    Key? key,
    required String tooltip,
    required VoidCallback? onPressed,
    required IconData icon,
    bool? isSelected,
    double iconSize = 18,
  }) => IconButton(
    key: key,
    tooltip: tooltip,
    onPressed: onPressed,
    isSelected: isSelected,
    constraints: const BoxConstraints.tightFor(width: 32, height: 32),
    padding: EdgeInsets.zero,
    visualDensity: VisualDensity.compact,
    iconSize: iconSize,
    icon: Icon(icon),
    style: ButtonStyle(
      tapTargetSize: MaterialTapTargetSize.shrinkWrap,
      fixedSize: const WidgetStatePropertyAll(Size.square(32)),
      backgroundColor: WidgetStateProperty.resolveWith(
        (states) => states.contains(WidgetState.selected)
            ? context.colors.secondaryContainer
            : null,
      ),
      foregroundColor: WidgetStateProperty.resolveWith(
        (states) => states.contains(WidgetState.selected)
            ? context.colors.onSecondaryContainer
            : null,
      ),
      shape: const WidgetStatePropertyAll(
        RoundedRectangleBorder(
          borderRadius: BorderRadius.all(Radius.circular(StudioRadii.sm)),
        ),
      ),
    ),
  );

  Widget _promptReader(BuildContext context, AgentPromptBlockViewData prompt) {
    if (prompt.content.isEmpty) {
      final l10n = context.l10n;
      final status = switch (prompt.status) {
        'notInitialized' => l10n.agentInfoPromptNotInitialized,
        'unavailableCold' => l10n.agentInfoColdUnreadable,
        _ => l10n.agentInfoPromptUnavailable,
      };
      return ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 52),
        child: _outlinedCard(
          context,
          Row(
            spacing: 8,
            children: [
              Icon(
                Icons.description_outlined,
                size: 18,
                color: context.colors.onSurfaceVariant,
              ),
              Expanded(child: Text(status, style: context.text.bodySmall)),
            ],
          ),
        ),
      );
    }
    return ConstrainedBox(
      constraints: const BoxConstraints(maxHeight: 460),
      child: _outlinedCard(
        context,
        SingleChildScrollView(
          primary: false,
          child: _rawPrompt || _query.isNotEmpty
              ? _rawText(context, prompt.content, _query)
              : _markdown(context, 'merged', prompt.content),
        ),
        color: context.colors.surfaceContainerLowest,
      ),
    );
  }

  Widget _markdown(BuildContext context, String id, String text) =>
      StudioMarkdown(
        id: 'agent-info-$id',
        text: text,
        variant: StudioMarkdownVariant.compact,
        isSafeLink: widget.isSafeLink,
        onLink: widget.onOpenLink,
        imageBuilder: widget.imageBuilder,
      );

  Widget _rawText(BuildContext context, String content, String query) =>
      SelectableText.rich(
        _highlighted(content, query, context),
        style: context.text.bodySmall?.copyWith(
          fontFamily: studioCodeFontFamily,
          height: 1.55,
        ),
      );

  TextSpan _highlighted(String text, String query, BuildContext context) {
    if (query.isEmpty) return TextSpan(text: text);
    final children = <TextSpan>[];
    var cursor = 0;
    for (final match in _searchPattern(query).allMatches(text)) {
      if (match.start > cursor) {
        children.add(TextSpan(text: text.substring(cursor, match.start)));
      }
      children.add(
        TextSpan(
          text: match[0],
          style: TextStyle(
            backgroundColor: context.colors.tertiaryContainer,
            color: context.colors.onTertiaryContainer,
          ),
        ),
      );
      cursor = match.end;
    }
    if (children.isEmpty) return TextSpan(text: text);
    if (cursor < text.length) {
      children.add(TextSpan(text: text.substring(cursor)));
    }
    return TextSpan(children: children);
  }

  Widget _sourceBlock(
    BuildContext context,
    String id,
    AgentPromptBlockViewData block, {
    bool raw = false,
    String query = '',
  }) => _expansionCard(
    context,
    key: ValueKey(id),
    initiallyExpanded: false,
    title: Row(
      spacing: 8,
      children: [
        Expanded(
          child: Wrap(
            spacing: 6,
            runSpacing: 4,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(block.label, style: context.text.titleSmall),
              if (block.kind case final kind?
                  when kind.isNotEmpty && !_sameLabel(kind, block.label))
                _chip(context, kind),
              if (block.path case final path?
                  when path.isNotEmpty && path != block.label)
                Text(path, style: context.text.labelSmall),
            ],
          ),
        ),
        Text(
          context.l10n.agentInfoCharacterCount(
            block.charCount ?? block.content.length,
          ),
          style: context.text.labelSmall,
        ),
      ],
    ),
    children: [
      if (block.content.isNotEmpty) ...[
        Align(
          alignment: AlignmentDirectional.centerEnd,
          child: _copyButton(context, block.content),
        ),
        raw
            ? _rawText(context, block.content, query)
            : _markdown(context, id, block.content),
      ],
    ],
  );

  Widget _copyButton(BuildContext context, String content) => _actionButton(
    context,
    tooltip: context.l10n.agentInfoCopy,
    onPressed: () => _copy(content),
    icon: Icons.content_copy,
    iconSize: 16,
  );

  Widget _runningChildThreadsSection(BuildContext context) {
    final l10n = context.l10n;
    return _section(
      context,
      key: const ValueKey('agent-info-running-child-threads'),
      title: l10n.agentInfoRunningChildThreads,
      children: [
        for (final child in widget.runningChildThreads)
          _runningChildThreadTile(context, child),
      ],
    );
  }

  Widget _runningChildThreadTile(
    BuildContext context,
    AgentRunningChildThreadViewData child,
  ) {
    final l10n = context.l10n;
    final statusLabel = switch (child.status) {
      AgentChildThreadStatus.running => l10n.agentInfoChildStatusRunning,
      AgentChildThreadStatus.waitingInteraction =>
        l10n.agentInfoChildStatusWaiting,
      AgentChildThreadStatus.stopping => l10n.agentInfoChildStatusStopping,
    };
    final indicatorColor = switch (child.status) {
      AgentChildThreadStatus.waitingInteraction => StudioTone.warning.indicator(
        context,
      ),
      AgentChildThreadStatus.running ||
      AgentChildThreadStatus.stopping => StudioTone.active.indicator(context),
    };
    final title = child.task.isNotEmpty ? child.task : child.role;
    final content = Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      decoration: BoxDecoration(
        color: context.colors.surfaceContainerLowest,
        borderRadius: BorderRadius.circular(StudioRadii.sm),
        border: Border.all(color: context.colors.outlineVariant),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Row(
            spacing: 8,
            children: [
              SizedBox(
                width: 14,
                height: 14,
                child: CircularProgressIndicator(
                  strokeWidth: 1.8,
                  color: indicatorColor,
                ),
              ),
              Expanded(
                child: Text(
                  title,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: context.text.bodySmall?.copyWith(
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              _chip(context, statusLabel),
            ],
          ),
          if (child.summary case final summary? when summary.isNotEmpty)
            Text(
              summary,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          if (child.role.isNotEmpty || child.modelId != null)
            Wrap(
              spacing: 4,
              runSpacing: 4,
              children: [
                if (child.role.isNotEmpty && !_sameLabel(child.role, title))
                  _chip(context, child.role),
                if (child.modelId case final modelId? when modelId.isNotEmpty)
                  _chip(context, modelId),
              ],
            ),
        ],
      ),
    );
    final onSelect = widget.onSelectChildThread;
    if (onSelect == null) return content;
    return Material(
      type: MaterialType.transparency,
      child: InkWell(
        key: ValueKey('agent-info-child-thread:${child.threadId}'),
        onTap: () => onSelect(child.threadId),
        borderRadius: BorderRadius.circular(StudioRadii.sm),
        child: content,
      ),
    );
  }

  Widget _backgroundTasksSection(BuildContext context) {
    final l10n = context.l10n;
    return _section(
      context,
      key: const ValueKey('agent-info-background-tasks'),
      title: l10n.agentInfoBackgroundTasks,
      children: [
        for (final task in widget.backgroundTasks)
          _backgroundTaskTile(context, task),
      ],
    );
  }

  Widget _backgroundTaskTile(
    BuildContext context,
    AgentBackgroundTaskViewData task,
  ) {
    final l10n = context.l10n;
    final (type, icon) = switch (task.kind) {
      AgentBackgroundTaskKind.program => (
        l10n.timelineToolDetailProgram,
        Icons.code,
      ),
      AgentBackgroundTaskKind.process => (
        l10n.conversationTaskProcess,
        Icons.terminal,
      ),
      AgentBackgroundTaskKind.tool => (
        l10n.timelineToolFallback,
        Icons.build_outlined,
      ),
    };
    final status = switch (task.state) {
      AgentBackgroundTaskState.running => l10n.timelineToolStateRunning,
      AgentBackgroundTaskState.awaitingApproval =>
        l10n.toolStatusAwaitingApproval,
      AgentBackgroundTaskState.cancelling => l10n.timelineToolStateCancelling,
    };
    final summary = task.summary.trim();
    final label = summary.isEmpty || summary == task.name ? type : summary;
    final arguments = task.arguments ?? '';
    final output = task.outputPreview ?? '';
    final interval = task.wakeIntervalMs;

    return TimelineActivityClock(
      startedAtMillis: task.startedAtMs,
      running: true,
      now: widget.now,
      builder: (context, seconds) => TimelineActivityDisclosure(
        key: ValueKey('agent-info-background-task:${task.identity}'),
        initiallyExpanded: widget.initiallyExpandBackgroundTasks,
        titleBuilder: (context, expanded) => TimelineActivityRow(
          label: label,
          icon: icon,
          active: task.state == AgentBackgroundTaskState.running,
          indicatorStyle: TimelineActivityIndicatorStyle.circularProgress,
          expanded: expanded,
          essentialMeta: status,
          meta: [
            status,
            if (task.domain == 'host') l10n.resourceHost,
            if (seconds != null) activityDurationLabel(context, seconds),
          ].join(' · '),
          semanticsLabel: [
            label,
            status,
            if (task.domain == 'host') l10n.resourceHost,
            task.identity,
          ].join(' · '),
        ),
        childrenPadding: const EdgeInsetsDirectional.only(
          start: TimelineActivityRow.contentIndent,
          bottom: 8,
        ),
        children: [
          if (task.kind == AgentBackgroundTaskKind.program)
            RunCodeDetailBody(
              arguments: arguments,
              rawSource: true,
              output: output,
            )
          else ...[
            if (arguments.isNotEmpty)
              StudioCodeBlock(
                text: arguments,
                language: l10n.timelineToolArguments,
                showHorizontalScrollbar: true,
              ),
            if (task.workingDirectory case final cwd? when cwd.isNotEmpty)
              SelectableText('${l10n.mcpCwd} · $cwd'),
            if (output.isNotEmpty)
              StudioCodeBlock(text: output, showHorizontalScrollbar: true),
          ],
          SelectableText('$type · ${task.identity}'),
          if (task.originProgramId case final origin?)
            SelectableText('${l10n.timelineToolDetailProgram} · $origin'),
          if (task.kind == AgentBackgroundTaskKind.program && interval != null)
            Text(
              interval == -1
                  ? l10n.conversationTaskWakeDisabled
                  : l10n.conversationTaskWakeInterval(
                      interval < 1000
                          ? l10n.timelineToolSeconds(interval / 1000)
                          : activityDurationLabel(context, interval ~/ 1000),
                    ),
            ),
        ],
      ),
    );
  }

  Widget _nativeDetails(BuildContext context, NativeAgentInfoViewData data) {
    final l10n = context.l10n;
    final writablePaths = data.writablePaths;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        if (data.userContextBlocks.isNotEmpty)
          _section(
            context,
            key: StudioDriverKeys.agentInfoUserContextSection,
            title: l10n.agentInfoUserContext,
            initiallyExpanded: false,
            children: [
              for (final (index, block) in data.userContextBlocks.indexed)
                _sourceBlock(context, 'user-context-$index', block),
            ],
          ),
        if (data.workspaceMode != null)
          _section(
            context,
            title: l10n.agentInfoWorkspace,
            children: [
              ?_fact(
                context,
                l10n.agentInfoWorkspaceRoot,
                data.workspaceRoot,
                monospace: true,
              ),
              ?_fact(
                context,
                l10n.agentInfoProjectRoot,
                data.projectRoot,
                monospace: true,
              ),
              ?_fact(
                context,
                l10n.agentInfoWorkspaceMode,
                data.workspaceMode,
                monospace: true,
              ),
              ?_fact(
                context,
                l10n.agentInfoWritablePaths,
                switch (writablePaths) {
                  null => l10n.agentInfoWritableScopeUnnarrowed,
                  [] => l10n.agentInfoProjectReadOnly,
                  final paths => paths.join('\n'),
                },
                monospace: writablePaths?.isNotEmpty == true,
              ),
            ],
          ),
        if (data.activeSkills.isNotEmpty ||
            data.activeMcpServers.isNotEmpty ||
            data.activeLspServers.isNotEmpty)
          _section(
            context,
            title: l10n.agentInfoActiveTools,
            children: [
              if (data.activeSkills.isNotEmpty)
                Wrap(
                  spacing: 8,
                  runSpacing: 5,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(l10n.agentInfoSkills, style: context.text.labelSmall),
                    for (final (name, source) in data.activeSkills)
                      ResourceTitle(
                        name,
                        labels: ResourceLabel.skill(source),
                        style: context.text.bodySmall,
                      ),
                  ],
                ),
              if (data.activeMcpServers.isNotEmpty)
                _tagGroup(
                  context,
                  'MCP',
                  data.activeMcpServers,
                  labels: widget.mcpLabels,
                ),
              if (data.activeLspServers.isNotEmpty)
                _tagGroup(context, 'LSP', data.activeLspServers),
            ],
          ),
        if (data.delegationMode != null || data.delegationPreference != null)
          _infoCard(
            context,
            l10n.agentInfoDelegation,
            [
              data.delegationMode,
              data.delegationPreference,
            ].whereType<String>().join(' · '),
          ),
      ],
    );
  }

  Widget _acpDetails(BuildContext context, AcpAgentInfoViewData data) {
    final l10n = context.l10n;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        if (data.latestHostState case final state? when state.isNotEmpty)
          _section(
            context,
            key: StudioDriverKeys.agentInfoHostStateSection,
            title: l10n.agentInfoHostState,
            initiallyExpanded: false,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Wrap(
                      spacing: 6,
                      runSpacing: 4,
                      children: [
                        if (data.workflowRevision case final revision?)
                          _chip(context, '${l10n.agentInfoRevision} $revision'),
                        if (data.runSequence case final run?)
                          _chip(context, '${l10n.agentInfoLatestRun} $run'),
                      ],
                    ),
                  ),
                  _copyButton(context, state),
                ],
              ),
              _markdown(context, 'host-state', state),
            ],
          ),
        _section(
          context,
          title: l10n.agentInfoConfigOptions,
          children: [
            switch (data.configOptions) {
              null => Text(l10n.agentInfoNotReported),
              [] => Text(l10n.agentInfoNoOptions),
              final options => _configOptions(context, options),
            },
          ],
        ),
        _section(
          context,
          title: l10n.agentInfoCapabilities,
          children: [
            if (data.capabilities.isNotEmpty)
              Wrap(
                spacing: 6,
                runSpacing: 6,
                children: [
                  for (final capability in data.capabilities)
                    _chip(
                      context,
                      capability.label,
                      leading: Icon(
                        capability.enabled ? Icons.check : Icons.remove,
                        size: 13,
                      ),
                    ),
                ],
              ),
            ?_fact(
              context,
              l10n.agentInfoServerInfo,
              [
                if (!_sameLabel(data.name, data.serverName)) ?data.serverName,
                ?data.serverVersion,
              ].join(' ').trim(),
            ),
            if (data.completedTurns case final turns?)
              ?_fact(context, l10n.agentInfoCompletedTurns, '$turns'),
            ?_fact(
              context,
              l10n.agentInfoStopReason,
              data.lastStopReason,
              monospace: true,
            ),
          ],
        ),
        if (data.activeMcpServers.isNotEmpty)
          _section(
            context,
            title: l10n.agentInfoActiveTools,
            children: [
              _tagGroup(
                context,
                'MCP',
                data.activeMcpServers,
                labels: widget.mcpLabels,
              ),
            ],
          ),
        _section(
          context,
          title: l10n.agentInfoWorkspaceAndHost,
          children: [
            ?_fact(
              context,
              l10n.agentInfoBusinessRoot,
              data.businessWorkspaceRoot,
              monospace: true,
            ),
            if (data.isSshRemote)
              ?_fact(
                context,
                l10n.agentInfoRemoteTarget,
                data.executionTargetLabel,
              ),
            ?_fact(
              context,
              l10n.agentInfoProtocolCwd,
              data.protocolCwd,
              monospace: true,
            ),
            ?_fact(
              context,
              l10n.agentInfoHostMcp,
              data.hostMcpSummaryAvailable
                  ? [
                      if (data.hostMcpInjected != null)
                        data.hostMcpInjected!
                            ? l10n.agentInfoInjected
                            : l10n.agentInfoNotInjected,
                      data.hostMcpTransport,
                      if (data.hostMcpToolCount != null)
                        l10n.agentInfoToolCount(data.hostMcpToolCount!),
                      l10n.agentInfoObservedCalls(data.observedToolCalls),
                    ].whereType<String>().join(' · ')
                  : null,
            ),
          ],
        ),
      ],
    );
  }

  Widget _configOptions(
    BuildContext context,
    List<AcpConfigOptionViewData> options,
  ) => Column(
    children: [
      for (final (index, option) in options.indexed) ...[
        if (index > 0) Divider(height: 1, color: context.colors.outlineVariant),
        Padding(
          padding: EdgeInsets.only(top: index == 0 ? 0 : 8, bottom: 8),
          child: _keyValueRow(
            _metricLabel(context, option.name),
            Text(
              option.value,
              style: context.text.bodySmall?.copyWith(
                fontWeight: FontWeight.w500,
              ),
            ),
            labelWidth: 108,
          ),
        ),
      ],
    ],
  );

  Widget _section(
    BuildContext context, {
    Key? key,
    required String title,
    required List<Widget> children,
    bool initiallyExpanded = true,
  }) => _expansionCard(
    context,
    key: key,
    title: Text(title, style: context.text.titleSmall),
    initiallyExpanded: initiallyExpanded,
    children: [
      for (final (index, child) in children.indexed)
        Padding(
          padding: EdgeInsets.only(top: index == 0 ? 0 : 8),
          child: child,
        ),
    ],
  );

  Widget _expansionCard(
    BuildContext context, {
    Key? key,
    required Widget title,
    required bool initiallyExpanded,
    required List<Widget> children,
  }) => _outlinedCard(
    context,
    key: key,
    padding: EdgeInsets.zero,
    Material(
      type: MaterialType.transparency,
      child: ExpansionTile(
        title: title,
        initiallyExpanded: initiallyExpanded,
        dense: true,
        visualDensity: VisualDensity.compact,
        minTileHeight: 40,
        tilePadding: const EdgeInsets.symmetric(horizontal: 12),
        childrenPadding: children.isEmpty
            ? EdgeInsets.zero
            : const EdgeInsets.fromLTRB(12, 0, 12, 12),
        expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
        shape: const Border(),
        collapsedShape: const Border(),
        children: children,
      ),
    ),
  );

  Widget _errorCard(BuildContext context, String message) => Container(
    padding: const EdgeInsets.all(12),
    decoration: BoxDecoration(
      color: context.colors.errorContainer,
      borderRadius: BorderRadius.circular(StudioRadii.sm),
    ),
    child: Row(
      children: [
        Icon(Icons.error_outline, color: context.colors.onErrorContainer),
        const SizedBox(width: 8),
        Expanded(
          child: Text(
            message,
            style: TextStyle(color: context.colors.onErrorContainer),
          ),
        ),
        if (widget.onRetry != null)
          TextButton(
            onPressed: widget.onRetry,
            child: Text(context.l10n.agentInfoRetry),
          ),
      ],
    ),
  );

  Widget _outlinedCard(
    BuildContext context,
    Widget child, {
    Key? key,
    Color? color,
    EdgeInsetsGeometry padding = const EdgeInsets.all(12),
  }) => Container(
    key: key,
    padding: padding,
    clipBehavior: Clip.antiAlias,
    decoration: BoxDecoration(
      color: color ?? context.colors.surfaceContainerLow,
      borderRadius: BorderRadius.circular(StudioRadii.md),
      border: Border.all(color: context.colors.outlineVariant),
    ),
    child: child,
  );

  Widget _infoCard(
    BuildContext context,
    String title,
    String value, {
    List<Widget> details = const [],
    List<String> badges = const [],
  }) => _outlinedCard(
    context,
    Column(
      spacing: 6,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        _metric(context, title, value),
        if (badges.isNotEmpty)
          Wrap(
            spacing: 4,
            runSpacing: 4,
            children: [for (final badge in badges) _chip(context, badge)],
          ),
        ...details,
      ],
    ),
  );

  Widget _metric(BuildContext context, String label, String value) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 3,
    children: [_metricLabel(context, label), _metricValue(context, value)],
  );

  Widget _metricLabel(BuildContext context, String label) => Text(
    label,
    style: context.text.labelMedium?.copyWith(
      color: context.colors.onSurfaceVariant,
    ),
  );

  Widget _metricValue(BuildContext context, String value) => Text(
    value,
    style: context.text.titleSmall?.copyWith(fontWeight: FontWeight.w600),
  );

  Widget? _fact(
    BuildContext context,
    String label,
    String? value, {
    bool monospace = false,
  }) {
    if (value == null || value.isEmpty) return null;
    final labelText = _metricLabel(context, label);
    final bodyStyle = context.text.bodySmall;
    final valueText = SelectableText(
      value,
      style: monospace
          ? bodyStyle?.copyWith(fontFamily: studioCodeFontFamily)
          : bodyStyle,
    );
    return LayoutBuilder(
      builder: (context, constraints) => constraints.maxWidth < 300
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 3,
              children: [labelText, valueText],
            )
          : _keyValueRow(labelText, valueText, labelWidth: 92),
    );
  }

  Widget _keyValueRow(
    Widget label,
    Widget value, {
    required double labelWidth,
  }) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 12,
    children: [
      SizedBox(width: labelWidth, child: label),
      Expanded(child: value),
    ],
  );

  Widget _tagGroup(
    BuildContext context,
    String title,
    List<String> values, {
    Map<String, List<ResourceLabel>> labels = const {},
  }) => Wrap(
    spacing: 5,
    runSpacing: 5,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      Text(title, style: context.text.labelSmall),
      for (final value in values)
        if (labels[value] case final badges? when badges.isNotEmpty)
          ResourceTitle(value, labels: badges, style: context.text.bodySmall)
        else
          _chip(context, value),
    ],
  );

  Widget _chip(BuildContext context, String label, {Widget? leading}) =>
      DecoratedBox(
        decoration: BoxDecoration(
          color: context.colors.secondaryContainer,
          borderRadius: BorderRadius.circular(StudioRadii.pill),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (leading != null) ...[leading, const SizedBox(width: 4)],
              Flexible(
                child: Text(
                  label,
                  style: context.text.labelSmall?.copyWith(
                    color: context.colors.onSecondaryContainer,
                  ),
                ),
              ),
            ],
          ),
        ),
      );

  RegExp _searchPattern(String query) =>
      RegExp(RegExp.escape(query), caseSensitive: false);

  int _matchCount(String text) =>
      _searchPattern(_query).allMatches(text).length;

  Future<void> _copy(String text) async {
    await Clipboard.setData(ClipboardData(text: text));
    if (!mounted) return;
    _copyFeedback?.cancel();
    setState(() => _copied = true);
    _copyFeedback = Timer(const Duration(milliseconds: 1400), () {
      setState(() => _copied = false);
    });
  }

  String _count(int value) => value.toString().replaceAllMapped(
    RegExp(r'\B(?=(\d{3})+(?!\d))'),
    (match) => ',',
  );

  bool _sameLabel(String? a, String? b) =>
      a?.trim().toLowerCase() == b?.trim().toLowerCase();
}
