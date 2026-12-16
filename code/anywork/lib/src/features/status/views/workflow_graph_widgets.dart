import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';

/// Runtime visual presentation payload stored inside each `vyuh_node_flow` node.
final class WorkflowRuntimeNodeData {
  const WorkflowRuntimeNodeData({
    required this.state,
    required this.isCurrent,
    required this.isVisited,
    required this.isForcedCurrent,
    required this.isTerminalRun,
    required this.isAbortFinal,
    required this.nextKind,
    required this.isSelected,
    required this.isHovered,
    required this.isDimmed,
    this.nextGuardHint,
  });

  final WorkflowRuntimeGraphStateView state;
  final bool isCurrent;
  final bool isVisited;
  final bool isForcedCurrent;
  final bool isTerminalRun;
  final bool isAbortFinal;
  final WorkflowNextRouteKind? nextKind;
  final bool isSelected;
  final bool isHovered;
  final bool isDimmed;
  final String? nextGuardHint;
}

/// Runtime visual metadata stored inside each `vyuh_node_flow` connection.
final class WorkflowRuntimeEdgeData {
  const WorkflowRuntimeEdgeData({
    required this.edge,
    required this.route,
    required this.isTraversed,
    required this.nextKind,
    required this.isFocused,
  });

  final WorkflowRuntimeGraphEdgeView edge;
  final WorkflowEdgeRoute route;
  final bool isTraversed;
  final WorkflowNextRouteKind? nextKind;
  final bool isFocused;
}

/// Stage card rendered inside the runtime workflow graph canvas.
class WorkflowGraphNodeCard extends StatelessWidget {
  const WorkflowGraphNodeCard({
    required this.data,
    required this.width,
    required this.height,
    required this.pulseAnimation,
    required this.animationsEnabled,
    super.key,
  });

  final WorkflowRuntimeNodeData data;
  final double width;
  final double height;
  final Animation<double> pulseAnimation;
  final bool animationsEnabled;

  @override
  Widget build(BuildContext context) {
    final animates =
        animationsEnabled &&
        ((data.isCurrent && !data.isTerminalRun) ||
            data.nextKind == WorkflowNextRouteKind.forward ||
            data.nextKind == WorkflowNextRouteKind.rework);

    if (!animates) {
      return _buildCard(context, pulseValue: 0.5);
    }
    return AnimatedBuilder(
      animation: pulseAnimation,
      builder: (context, _) =>
          _buildCard(context, pulseValue: pulseAnimation.value),
    );
  }

  Widget _buildCard(BuildContext context, {required double pulseValue}) {
    final state = data.state;
    final colors = context.colors;
    final status = context.statusColors;
    final isFinal = state.kind == WorkflowStateKind.finalState;
    final title = state.title.trim().isEmpty
        ? context.workflowStateLabel(state.id)
        : state.title;

    final isActiveCurrent = data.isCurrent && !data.isTerminalRun;
    final isTerminalCurrent = data.isCurrent && data.isTerminalRun;
    final isForwardNext = data.nextKind == WorkflowNextRouteKind.forward;
    final isReworkNext = data.nextKind == WorkflowNextRouteKind.rework;
    final isAbortNext = data.nextKind == WorkflowNextRouteKind.abort;

    final Color accentColor;
    final Color backgroundColor;
    final Color borderColor;
    final double borderWidth;
    final List<BoxShadow> shadows;

    if (isActiveCurrent) {
      accentColor = status.activeIndicator;
      backgroundColor = Color.lerp(
        colors.surfaceContainerLowest,
        accentColor,
        0.10 + 0.05 * pulseValue,
      )!;
      borderColor = accentColor;
      borderWidth = 2.4;
      shadows = [
        BoxShadow(
          color: accentColor.withValues(alpha: 0.18 + 0.18 * pulseValue),
          blurRadius: 14 + 6 * pulseValue,
          spreadRadius: 1.0 + 1.5 * pulseValue,
        ),
      ];
    } else if (isTerminalCurrent) {
      accentColor = data.isAbortFinal ? colors.error : status.success;
      backgroundColor = data.isAbortFinal
          ? colors.errorContainer.withValues(alpha: 0.72)
          : status.successContainer.withValues(alpha: 0.85);
      borderColor = accentColor;
      borderWidth = 2.0;
      shadows = [
        BoxShadow(
          color: accentColor.withValues(alpha: 0.16),
          blurRadius: 12,
          offset: const Offset(0, 3),
        ),
      ];
    } else if (isForwardNext) {
      accentColor = status.activeIndicator;
      backgroundColor = Color.lerp(
        colors.surfaceContainerLowest,
        accentColor,
        0.05 + 0.06 * pulseValue,
      )!;
      borderColor = accentColor.withValues(alpha: 0.58 + 0.42 * pulseValue);
      borderWidth = 1.8;
      shadows = [
        BoxShadow(
          color: accentColor.withValues(alpha: 0.09 + 0.16 * pulseValue),
          blurRadius: 10 + 6 * pulseValue,
          spreadRadius: 0.5 + 0.8 * pulseValue,
        ),
      ];
    } else if (isReworkNext) {
      accentColor = status.warning;
      backgroundColor = Color.lerp(
        data.isVisited
            ? status.successContainer.withValues(alpha: 0.55)
            : colors.surfaceContainerLowest,
        accentColor,
        0.06 + 0.06 * pulseValue,
      )!;
      borderColor = accentColor.withValues(alpha: 0.52 + 0.44 * pulseValue);
      borderWidth = 1.6;
      shadows = [
        BoxShadow(
          color: accentColor.withValues(alpha: 0.08 + 0.12 * pulseValue),
          blurRadius: 9 + 4 * pulseValue,
        ),
      ];
    } else if (data.isVisited) {
      accentColor = status.success;
      backgroundColor = status.successContainer.withValues(alpha: 0.68);
      borderColor = accentColor.withValues(alpha: 0.42);
      borderWidth = 1.2;
      shadows = const [];
    } else if (isAbortNext && (data.isHovered || data.isSelected)) {
      accentColor = colors.error;
      backgroundColor = colors.errorContainer.withValues(alpha: 0.45);
      borderColor = colors.error.withValues(alpha: 0.6);
      borderWidth = 1.3;
      shadows = const [];
    } else {
      accentColor = colors.onSurfaceVariant;
      backgroundColor = isFinal
          ? colors.surfaceContainerLow
          : colors.surfaceContainerLowest;
      borderColor = colors.outlineVariant;
      borderWidth = 1.0;
      shadows = const [];
    }

    final effectiveBorderColor = data.isSelected
        ? (isActiveCurrent ? status.activeIndicator : colors.primary)
        : data.isHovered && !isActiveCurrent
        ? accentColor.withValues(alpha: 0.85)
        : borderColor;
    final effectiveBorderWidth = data.isSelected
        ? (isActiveCurrent ? 2.8 : (borderWidth < 2.0 ? 2.0 : borderWidth))
        : borderWidth;
    final effectiveShadows = data.isSelected || data.isHovered
        ? [
            ...shadows,
            BoxShadow(
              color: colors.shadow.withValues(alpha: 0.08),
              blurRadius: 10,
              offset: const Offset(0, 3),
            ),
          ]
        : shadows;

    final radius = BorderRadius.circular(isFinal ? 14 : StudioRadii.sm);

    final tooltipLines = <String>[
      '$title (${state.id})',
      if (data.nextGuardHint != null && data.nextGuardHint!.trim().isNotEmpty)
        '${context.l10n.workflowGraphTransitionCondition}：${data.nextGuardHint!.trim()}',
    ];

    final card = Tooltip(
      message: tooltipLines.join('\n'),
      waitDuration: const Duration(milliseconds: 350),
      child: AnimatedOpacity(
        duration: const Duration(milliseconds: 160),
        opacity: data.isDimmed ? 0.42 : 1.0,
        child: Container(
          key: ValueKey('workflow-graph-node-${state.id}'),
          width: width,
          height: height,
          padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 8),
          decoration: BoxDecoration(
            color: backgroundColor,
            borderRadius: radius,
            border: Border.all(
              color: effectiveBorderColor,
              width: effectiveBorderWidth,
            ),
            boxShadow: effectiveShadows,
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Row(
                children: [
                  _StageLeadingIndicator(
                    isActiveCurrent: isActiveCurrent,
                    isTerminalCurrent: isTerminalCurrent,
                    isAbortFinal: data.isAbortFinal,
                    isFinal: isFinal,
                    isVisited: data.isVisited,
                    nextKind: data.nextKind,
                    accentColor: accentColor,
                    pulseValue: pulseValue,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: context.text.titleSmall?.copyWith(
                        color: colors.onSurface,
                        fontSize: 13,
                        fontWeight: data.isCurrent || isForwardNext
                            ? FontWeight.w700
                            : FontWeight.w600,
                      ),
                    ),
                  ),
                ],
              ),
              _StageBadgesRow(data: data, isFinal: isFinal),
            ],
          ),
        ),
      ),
    );

    return card;
  }
}

class _StageLeadingIndicator extends StatelessWidget {
  const _StageLeadingIndicator({
    required this.isActiveCurrent,
    required this.isTerminalCurrent,
    required this.isAbortFinal,
    required this.isFinal,
    required this.isVisited,
    required this.nextKind,
    required this.accentColor,
    required this.pulseValue,
  });

  final bool isActiveCurrent;
  final bool isTerminalCurrent;
  final bool isAbortFinal;
  final bool isFinal;
  final bool isVisited;
  final WorkflowNextRouteKind? nextKind;
  final Color accentColor;
  final double pulseValue;

  @override
  Widget build(BuildContext context) {
    if (isActiveCurrent) {
      return SizedBox(
        width: 18,
        height: 18,
        child: Stack(
          alignment: Alignment.center,
          children: [
            Container(
              width: 12 + 6 * pulseValue,
              height: 12 + 6 * pulseValue,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: accentColor.withValues(alpha: 0.28 - 0.16 * pulseValue),
              ),
            ),
            Container(
              width: 8,
              height: 8,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: accentColor,
              ),
            ),
          ],
        ),
      );
    }

    if (isTerminalCurrent) {
      return Icon(
        isAbortFinal ? Icons.cancel_rounded : Icons.check_circle_rounded,
        size: 16,
        color: accentColor,
      );
    }

    if (nextKind == WorkflowNextRouteKind.forward) {
      return Container(
        width: 18,
        height: 18,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          color: accentColor.withValues(alpha: 0.14 + 0.10 * pulseValue),
        ),
        child: Icon(
          isFinal ? Icons.flag_rounded : Icons.arrow_forward_rounded,
          size: 12,
          color: accentColor,
        ),
      );
    }

    if (nextKind == WorkflowNextRouteKind.rework) {
      return Container(
        width: 18,
        height: 18,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          color: accentColor.withValues(alpha: 0.14 + 0.08 * pulseValue),
        ),
        child: Icon(Icons.replay_rounded, size: 12, color: accentColor),
      );
    }

    if (isVisited) {
      return Icon(Icons.check_circle_rounded, size: 16, color: accentColor);
    }

    if (isFinal) {
      return Icon(
        isAbortFinal ? Icons.stop_circle_outlined : Icons.flag_outlined,
        size: 15,
        color: accentColor,
      );
    }

    return Icon(
      Icons.radio_button_unchecked_rounded,
      size: 15,
      color: accentColor.withValues(alpha: 0.7),
    );
  }
}

class _StageBadgesRow extends StatelessWidget {
  const _StageBadgesRow({required this.data, required this.isFinal});

  final WorkflowRuntimeNodeData data;
  final bool isFinal;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final status = context.statusColors;
    final l10n = context.l10n;
    final stateId = data.state.id;

    final badges = <Widget>[];
    if (data.isCurrent) {
      final currentBg = data.isTerminalRun
          ? (data.isAbortFinal ? colors.error : status.success)
          : status.activeIndicator;
      badges.add(
        _WorkflowBadgePill(
          key: ValueKey('workflow-graph-current-$stateId'),
          label: l10n.workflowGraphStateCurrent,
          background: currentBg,
          foreground: colors.surfaceContainerLowest,
        ),
      );
      if (data.isForcedCurrent) {
        badges.add(
          _WorkflowBadgePill(
            label: l10n.workflowGraphStateForced,
            background: status.warning,
            foreground: colors.surfaceContainerLowest,
          ),
        );
      }
    } else {
      if (data.isVisited) {
        badges.add(
          _WorkflowBadgePill(
            label: l10n.workflowGraphStateVisited,
            background: status.successContainer,
            foreground: status.success,
          ),
        );
      }
      if (data.nextKind == WorkflowNextRouteKind.forward) {
        badges.add(
          _WorkflowBadgePill(
            key: ValueKey('workflow-graph-next-$stateId'),
            label: l10n.workflowGraphStateNext,
            background: status.activeIndicator.withValues(alpha: 0.18),
            foreground: status.activeIndicator,
          ),
        );
      } else if (data.nextKind == WorkflowNextRouteKind.rework) {
        badges.add(
          _WorkflowBadgePill(
            key: ValueKey('workflow-graph-rework-$stateId'),
            label: l10n.workflowGraphStateRework,
            background: status.warningContainer,
            foreground: status.warning,
          ),
        );
      } else if (isFinal && !data.isVisited) {
        badges.add(
          _WorkflowBadgePill(
            label: l10n.workflowGraphStateFinal,
            background: colors.surfaceContainerHighest.withValues(alpha: 0.7),
            foreground: colors.onSurfaceVariant,
          ),
        );
      }
    }

    if (badges.isEmpty) {
      return const SizedBox(height: 16);
    }

    return SizedBox(
      height: 18,
      child: Row(
        children: [
          for (var i = 0; i < badges.length; i += 1) ...[
            if (i > 0) const SizedBox(width: 4),
            Flexible(child: badges[i]),
          ],
        ],
      ),
    );
  }
}

class _WorkflowBadgePill extends StatelessWidget {
  const _WorkflowBadgePill({
    required this.label,
    required this.background,
    required this.foreground,
    super.key,
  });

  final String label;
  final Color background;
  final Color foreground;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1.5),
      decoration: BoxDecoration(
        color: background,
        borderRadius: BorderRadius.circular(StudioRadii.xs),
      ),
      child: Text(
        label,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: context.text.labelSmall?.copyWith(
          color: foreground,
          fontSize: 10,
          height: 1.2,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }
}

/// Compact floating bottom-right control pill for viewport & visibility actions.
class WorkflowGraphCanvasControls extends StatelessWidget {
  const WorkflowGraphCanvasControls({
    required this.hasCurrentState,
    required this.showAllEdges,
    required this.hasHiddenBackgroundEdges,
    required this.onFocusCurrent,
    required this.onZoomOut,
    required this.onZoomIn,
    required this.onFitView,
    required this.onToggleShowAllEdges,
    super.key,
  });

  final bool hasCurrentState;
  final bool showAllEdges;
  final bool hasHiddenBackgroundEdges;
  final VoidCallback onFocusCurrent;
  final VoidCallback onZoomOut;
  final VoidCallback onZoomIn;
  final VoidCallback onFitView;
  final VoidCallback onToggleShowAllEdges;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final l10n = context.l10n;
    final status = context.statusColors;

    return Material(
      color: colors.surfaceContainerLowest.withValues(alpha: 0.94),
      elevation: 1,
      shadowColor: colors.shadow.withValues(alpha: 0.14),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(StudioRadii.sm),
        side: BorderSide(color: colors.outlineVariant),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (hasHiddenBackgroundEdges || showAllEdges)
            _CanvasControlButton(
              key: const ValueKey('workflow-graph-toggle-all-edges'),
              icon: showAllEdges
                  ? Icons.hub_rounded
                  : Icons.filter_alt_outlined,
              tooltip: showAllEdges
                  ? l10n.workflowGraphFocusKeyEdges
                  : l10n.workflowGraphShowAllEdges,
              active: showAllEdges,
              activeColor: status.activeIndicator,
              onPressed: onToggleShowAllEdges,
            ),
          if (hasCurrentState)
            _CanvasControlButton(
              key: const ValueKey('workflow-graph-focus-current'),
              icon: Icons.my_location_rounded,
              tooltip: l10n.workflowGraphFocusCurrent,
              onPressed: onFocusCurrent,
            ),
          _CanvasControlButton(
            key: const ValueKey('workflow-graph-zoom-out'),
            icon: Icons.remove_rounded,
            tooltip: l10n.modeEditorZoomOut,
            onPressed: onZoomOut,
          ),
          _CanvasControlButton(
            key: const ValueKey('workflow-graph-zoom-in'),
            icon: Icons.add_rounded,
            tooltip: l10n.modeEditorZoomIn,
            onPressed: onZoomIn,
          ),
          _CanvasControlButton(
            key: const ValueKey('workflow-graph-fit-view'),
            icon: Icons.fit_screen_outlined,
            tooltip: l10n.modeEditorFitView,
            onPressed: onFitView,
          ),
        ],
      ),
    );
  }
}

class _CanvasControlButton extends StatelessWidget {
  const _CanvasControlButton({
    required this.icon,
    required this.tooltip,
    required this.onPressed,
    this.active = false,
    this.activeColor,
    super.key,
  });

  final IconData icon;
  final String tooltip;
  final VoidCallback onPressed;
  final bool active;
  final Color? activeColor;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    return IconButton(
      visualDensity: VisualDensity.compact,
      constraints: const BoxConstraints.tightFor(width: 30, height: 30),
      padding: EdgeInsets.zero,
      tooltip: tooltip,
      style: active
          ? IconButton.styleFrom(
              backgroundColor: (activeColor ?? colors.primary).withValues(
                alpha: 0.14,
              ),
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(StudioRadii.xs),
              ),
            )
          : null,
      icon: Icon(
        icon,
        size: 16,
        color: active
            ? (activeColor ?? colors.primary)
            : colors.onSurfaceVariant,
      ),
      onPressed: onPressed,
    );
  }
}

/// Route option displayed inside the stage inspection detail card.
final class WorkflowDetailRouteItem {
  const WorkflowDetailRouteItem({
    required this.edge,
    required this.targetTitle,
    required this.kind,
    required this.selected,
  });

  final WorkflowRuntimeGraphEdgeView edge;
  final String targetTitle;
  final WorkflowNextRouteKind kind;
  final bool selected;
}

/// Dismissible bottom detail sheet showing selected stage or transition details.
class WorkflowGraphDetailSheet extends StatelessWidget {
  const WorkflowGraphDetailSheet.stage({
    required WorkflowRuntimeGraphStateView this.state,
    required String this.title,
    required this.routes,
    required this.onClose,
    required this.onSelectEdge,
    this.maxHeight = 220,
    super.key,
  }) : edge = null,
       edgeSourceTitle = null,
       edgeTargetTitle = null,
       edgeKind = null;

  const WorkflowGraphDetailSheet.edge({
    required WorkflowRuntimeGraphEdgeView this.edge,
    required String this.edgeSourceTitle,
    required String this.edgeTargetTitle,
    required WorkflowNextRouteKind this.edgeKind,
    required this.onClose,
    this.maxHeight = 220,
    super.key,
  }) : state = null,
       title = null,
       routes = const [],
       onSelectEdge = null;

  final WorkflowRuntimeGraphStateView? state;
  final String? title;
  final List<WorkflowDetailRouteItem> routes;
  final WorkflowRuntimeGraphEdgeView? edge;
  final String? edgeSourceTitle;
  final String? edgeTargetTitle;
  final WorkflowNextRouteKind? edgeKind;
  final VoidCallback onClose;
  final ValueChanged<String>? onSelectEdge;
  final double maxHeight;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    return Material(
      key: const ValueKey('workflow-graph-detail-sheet'),
      color: colors.surfaceContainerLowest.withValues(alpha: 0.97),
      elevation: 3,
      shadowColor: colors.shadow.withValues(alpha: 0.16),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(10),
        side: BorderSide(color: colors.outlineVariant),
      ),
      child: ConstrainedBox(
        constraints: BoxConstraints(maxHeight: maxHeight),
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(12, 10, 10, 10),
          child: state != null
              ? _buildStageBody(context, state!)
              : _buildEdgeBody(context, edge!),
        ),
      ),
    );
  }

  Widget _buildStageBody(
    BuildContext context,
    WorkflowRuntimeGraphStateView state,
  ) {
    final colors = context.colors;
    final l10n = context.l10n;
    final instructions = state.instructions.trim();

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          children: [
            Expanded(
              child: Row(
                children: [
                  Flexible(
                    child: Text(
                      title!,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: context.text.titleSmall?.copyWith(
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    state.id,
                    style: context.text.labelSmall?.copyWith(
                      color: colors.onSurfaceVariant,
                      fontFamily: 'monospace',
                    ),
                  ),
                ],
              ),
            ),
            IconButton(
              key: const ValueKey('workflow-graph-detail-close'),
              visualDensity: VisualDensity.compact,
              constraints: const BoxConstraints.tightFor(width: 26, height: 26),
              padding: EdgeInsets.zero,
              tooltip: l10n.modeEditorClose,
              icon: const Icon(Icons.close_rounded, size: 16),
              onPressed: onClose,
            ),
          ],
        ),
        if (instructions.isNotEmpty) ...[
          const SizedBox(height: 6),
          Text(
            instructions,
            style: context.text.bodySmall?.copyWith(
              color: colors.onSurface.withValues(alpha: 0.88),
              height: 1.4,
            ),
          ),
        ],
        if (routes.isNotEmpty) ...[
          const SizedBox(height: 8),
          Text(
            l10n.workflowGraphNextRoutesTitle,
            style: context.text.labelSmall?.copyWith(
              color: colors.onSurfaceVariant,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 4),
          for (final item in routes)
            _RouteRow(
              item: item,
              onTap: onSelectEdge == null
                  ? null
                  : () => onSelectEdge!(item.edge.id),
            ),
        ],
      ],
    );
  }

  Widget _buildEdgeBody(
    BuildContext context,
    WorkflowRuntimeGraphEdgeView edge,
  ) {
    final colors = context.colors;
    final l10n = context.l10n;
    final guard = edge.guard.trim();

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          children: [
            _RouteKindPill(kind: edgeKind!),
            const SizedBox(width: 8),
            Expanded(
              child: Text(
                '$edgeSourceTitle → $edgeTargetTitle',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: context.text.titleSmall?.copyWith(
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            IconButton(
              key: const ValueKey('workflow-graph-detail-close'),
              visualDensity: VisualDensity.compact,
              constraints: const BoxConstraints.tightFor(width: 26, height: 26),
              padding: EdgeInsets.zero,
              tooltip: l10n.modeEditorClose,
              icon: const Icon(Icons.close_rounded, size: 16),
              onPressed: onClose,
            ),
          ],
        ),
        if (guard.isNotEmpty) ...[
          const SizedBox(height: 6),
          Text(
            guard,
            style: context.text.bodySmall?.copyWith(
              color: colors.onSurface.withValues(alpha: 0.88),
              height: 1.4,
            ),
          ),
        ],
      ],
    );
  }
}

class _RouteRow extends StatelessWidget {
  const _RouteRow({required this.item, this.onTap});

  final WorkflowDetailRouteItem item;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final guard = item.edge.guard.trim();
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(StudioRadii.xs),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 4, horizontal: 4),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _RouteKindPill(kind: item.kind),
            const SizedBox(width: 6),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    item.targetTitle,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: context.text.labelMedium?.copyWith(
                      fontWeight: FontWeight.w600,
                      color: colors.onSurface,
                    ),
                  ),
                  if (guard.isNotEmpty)
                    Text(
                      guard,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: context.text.bodySmall?.copyWith(
                        fontSize: 11.5,
                        color: colors.onSurfaceVariant,
                        height: 1.3,
                      ),
                    ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _RouteKindPill extends StatelessWidget {
  const _RouteKindPill({required this.kind});

  final WorkflowNextRouteKind kind;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final status = context.statusColors;
    final l10n = context.l10n;
    final (label, bg, fg) = switch (kind) {
      WorkflowNextRouteKind.forward => (
        l10n.workflowGraphRouteKindForward,
        status.activeIndicator.withValues(alpha: 0.14),
        status.activeIndicator,
      ),
      WorkflowNextRouteKind.rework => (
        l10n.workflowGraphRouteKindRework,
        status.warningContainer,
        status.warning,
      ),
      WorkflowNextRouteKind.abort => (
        l10n.workflowGraphRouteKindAbort,
        colors.errorContainer,
        colors.error,
      ),
    };
    return _WorkflowBadgePill(label: label, background: bg, foreground: fg);
  }
}
