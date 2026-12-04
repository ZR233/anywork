import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../l10n/studio_l10n.dart';

class StudioCopyIconButton extends StatefulWidget {
  const StudioCopyIconButton({
    super.key,
    this.text,
    this.textBuilder,
    this.tooltip,
    this.copiedTooltip,
    this.iconSize = 16,
    this.buttonKey,
    this.onCopied,
  }) : assert((text == null) != (textBuilder == null));

  final String? text;

  /// Returns null if the content is no longer available.
  final FutureOr<String?> Function()? textBuilder;
  final String? tooltip;
  final String? copiedTooltip;
  final double iconSize;
  final Key? buttonKey;
  final VoidCallback? onCopied;

  @override
  State<StudioCopyIconButton> createState() => _StudioCopyIconButtonState();
}

class _StudioCopyIconButtonState extends State<StudioCopyIconButton> {
  Timer? _reset;
  bool _copying = false;
  bool _copied = false;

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
  Widget build(BuildContext context) => SelectionContainer.disabled(
    child: IconButton(
      key: widget.buttonKey,
      tooltip: _copied
          ? widget.copiedTooltip ?? context.l10n.agentInfoCopied
          : widget.tooltip ?? context.l10n.agentInfoCopy,
      onPressed: _copy,
      iconSize: widget.iconSize,
      constraints: const BoxConstraints(minWidth: 32, minHeight: 32),
      padding: const EdgeInsets.all(6),
      visualDensity: VisualDensity.compact,
      icon: Icon(_copied ? Icons.check_rounded : Icons.content_copy_rounded),
    ),
  );
}
