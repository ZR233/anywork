import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';
import '../l10n/studio_l10n.dart';

class StudioCopyIconButton extends StatefulWidget {
  const StudioCopyIconButton({
    super.key,
    this.text,
    this.textBuilder,
    this.tooltip,
    this.copiedTooltip,
    this.iconSize = 16,
    this.padding = const EdgeInsets.all(6),
    this.constraints = const BoxConstraints(minWidth: 32, minHeight: 32),
    this.idleOpacity = 1.0,
    this.revealed = false,
    this.buttonKey,
    this.onCopied,
  }) : assert((text == null) != (textBuilder == null));

  final String? text;

  /// Returns null if the content is no longer available.
  final FutureOr<String?> Function()? textBuilder;
  final String? tooltip;
  final String? copiedTooltip;
  final double iconSize;
  final EdgeInsetsGeometry padding;
  final BoxConstraints constraints;
  final double idleOpacity;
  final bool revealed;
  final Key? buttonKey;
  final VoidCallback? onCopied;

  @override
  State<StudioCopyIconButton> createState() => _StudioCopyIconButtonState();
}

class _StudioCopyIconButtonState extends State<StudioCopyIconButton> {
  Timer? _reset;
  bool _copying = false;
  bool _copied = false;
  bool _hovered = false;
  bool _focused = false;

  Future<void> _copy() async {
    if (_copying) return;
    _copying = true;
    try {
      final text = widget.text ?? await widget.textBuilder?.call();
      if (!mounted || text == null || text.isEmpty) return;
      await Clipboard.setData(ClipboardData(text: text));
      if (!mounted) return;

      _reset?.cancel();
      setState(() => _copied = true);
      _reset = Timer(const Duration(milliseconds: 1500), () {
        if (!mounted) return;
        setState(() => _copied = false);
      });
      widget.onCopied?.call();
    } finally {
      _copying = false;
    }
  }

  @override
  void dispose() {
    _reset?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final button = SelectionContainer.disabled(
      child: IconButton(
        key: widget.buttonKey,
        tooltip: _copied
            ? widget.copiedTooltip ?? context.l10n.agentInfoCopied
            : widget.tooltip ?? context.l10n.agentInfoCopy,
        onPressed: _copy,
        iconSize: widget.iconSize,
        constraints: widget.constraints,
        padding: widget.padding,
        visualDensity: VisualDensity.compact,
        style: IconButton.styleFrom(
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        ),
        icon: Icon(
          _copied ? Icons.check_rounded : Icons.content_copy_rounded,
          color: _copied ? colors.primary : colors.onSurfaceVariant,
        ),
      ),
    );
    if (widget.idleOpacity >= 1.0) return button;
    final active = _hovered || _focused || _copied || widget.revealed;
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: Focus(
        canRequestFocus: false,
        onFocusChange: (focused) => setState(() => _focused = focused),
        child: AnimatedOpacity(
          opacity: active ? 1.0 : widget.idleOpacity,
          duration: const Duration(milliseconds: 140),
          child: button,
        ),
      ),
    );
  }
}
