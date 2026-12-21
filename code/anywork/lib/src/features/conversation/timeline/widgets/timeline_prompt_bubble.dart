import 'package:flutter/rendering.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';

/// Normal 与 ACP 会话共用的用户输入气泡容器。
///
/// 统一表面色、细腻边线、非对称圆角与内边距；当 [collapsible] 为 `true` 时，
/// 超长用户输入自动在达到 [foldThresholdHeight] 后折叠为 [collapsedMaxHeight]，
/// 并附带可点击渐隐遮罩与展开/收起按钮。
class TimelinePromptBubble extends StatelessWidget {
  const TimelinePromptBubble({
    super.key,
    required this.child,
    this.collapsible = false,
    this.toggleKey,
    this.collapsedMaxHeight = 180.0,
    this.foldThresholdHeight = 360.0,
    this.padding = const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
  });

  final Widget child;
  final bool collapsible;
  final Key? toggleKey;
  final double collapsedMaxHeight;
  final double foldThresholdHeight;
  final EdgeInsetsGeometry padding;

  @override
  Widget build(BuildContext context) {
    final bubbleColor = context.colors.surfaceContainerLow;
    final content = collapsible
        ? _CollapsiblePromptBody(
            toggleKey: toggleKey,
            bubbleColor: bubbleColor,
            collapsedMaxHeight: collapsedMaxHeight,
            foldThresholdHeight: foldThresholdHeight,
            child: child,
          )
        : child;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: bubbleColor,
        border: Border.all(
          color: context.colors.outlineVariant.withValues(alpha: 0.45),
        ),
        borderRadius: const BorderRadiusDirectional.only(
          topStart: Radius.circular(16),
          topEnd: Radius.circular(16),
          bottomStart: Radius.circular(16),
          bottomEnd: Radius.circular(4),
        ),
      ),
      child: Padding(padding: padding, child: content),
    );
  }
}

class _CollapsiblePromptBody extends StatefulWidget {
  const _CollapsiblePromptBody({
    required this.bubbleColor,
    required this.child,
    this.toggleKey,
    this.collapsedMaxHeight = 180.0,
    this.foldThresholdHeight = 360.0,
  });

  final Key? toggleKey;
  final Color bubbleColor;
  final Widget child;
  final double collapsedMaxHeight;
  final double foldThresholdHeight;

  @override
  State<_CollapsiblePromptBody> createState() => _CollapsiblePromptBodyState();
}

class _CollapsiblePromptBodyState extends State<_CollapsiblePromptBody> {
  bool _tallEnough = false;
  bool _expanded = false;

  void _onChildHeightChanged(double height) {
    final next = height >= widget.foldThresholdHeight;
    if (next == _tallEnough || !mounted) return;
    setState(() => _tallEnough = next);
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final collapsed = _tallEnough && !_expanded;
    final measured = _MeasurePromptHeight(
      onHeightChanged: _onChildHeightChanged,
      child: widget.child,
    );

    final Widget body;
    if (!collapsed) {
      body = measured;
    } else {
      body = Stack(
        children: [
          ConstrainedBox(
            constraints: BoxConstraints(maxHeight: widget.collapsedMaxHeight),
            child: ClipRect(
              child: SingleChildScrollView(
                primary: false,
                physics: const NeverScrollableScrollPhysics(),
                child: measured,
              ),
            ),
          ),
          Positioned(
            left: 0,
            right: 0,
            bottom: 0,
            height: 44,
            // 渐隐遮罩本身就是展开热区；上方可见正文仍由文本选择手势处理。
            child: Semantics(
              button: true,
              label: l10n.timelineOutcomeShowMore,
              child: MouseRegion(
                cursor: SystemMouseCursors.click,
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: () => setState(() => _expanded = true),
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      gradient: LinearGradient(
                        begin: Alignment.topCenter,
                        end: Alignment.bottomCenter,
                        colors: [
                          widget.bubbleColor.withValues(alpha: 0.0),
                          widget.bubbleColor.withValues(alpha: 0.94),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ],
      );
    }

    if (!_tallEnough) return body;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        body,
        const SizedBox(height: 4),
        TextButton.icon(
          key: widget.toggleKey,
          onPressed: () => setState(() => _expanded = !_expanded),
          style: TextButton.styleFrom(
            visualDensity: VisualDensity.compact,
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            minimumSize: const Size(0, 32),
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            foregroundColor: context.colors.primary,
          ),
          icon: Icon(
            _expanded
                ? Icons.keyboard_arrow_up_rounded
                : Icons.keyboard_arrow_down_rounded,
            size: 16,
          ),
          label: Text(
            _expanded
                ? l10n.timelineOutcomeShowLess
                : l10n.timelineOutcomeShowMore,
            style: context.text.labelSmall?.copyWith(
              color: context.colors.primary,
              fontWeight: FontWeight.w600,
            ),
          ),
        ),
      ],
    );
  }
}

class _MeasurePromptHeight extends SingleChildRenderObjectWidget {
  const _MeasurePromptHeight({required this.onHeightChanged, super.child});

  final ValueChanged<double> onHeightChanged;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _RenderMeasurePromptHeight(onHeightChanged);

  @override
  void updateRenderObject(
    BuildContext context,
    covariant _RenderMeasurePromptHeight renderObject,
  ) {
    renderObject.onHeightChanged = onHeightChanged;
  }
}

class _RenderMeasurePromptHeight extends RenderProxyBox {
  _RenderMeasurePromptHeight(this.onHeightChanged);

  ValueChanged<double> onHeightChanged;
  double? _lastHeight;

  @override
  void performLayout() {
    super.performLayout();
    final currentHeight = child?.size.height ?? 0;
    if (_lastHeight != null && (currentHeight - _lastHeight!).abs() < 0.5) {
      return;
    }
    _lastHeight = currentHeight;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      onHeightChanged(currentHeight);
    });
  }
}
