import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';

/// Copies a displayed path and owns its short-lived copied feedback.
class TimelineCopyPathButton extends StatefulWidget {
  const TimelineCopyPathButton({
    required this.path,
    this.padding = 3,
    super.key,
  });

  final String path;
  final double padding;

  @override
  State<TimelineCopyPathButton> createState() => _TimelineCopyPathButtonState();
}

class _TimelineCopyPathButtonState extends State<TimelineCopyPathButton> {
  bool _copied = false;
  Timer? _timer;

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  void _copy() {
    unawaited(Clipboard.setData(ClipboardData(text: widget.path)));
    _timer?.cancel();
    setState(() => _copied = true);
    _timer = Timer(const Duration(milliseconds: 1600), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Tooltip(
      message: _copied
          ? l10n.timelineOutcomeCopied
          : l10n.timelinePatchCopyPath,
      child: InkWell(
        onTap: _copy,
        borderRadius: const BorderRadius.all(Radius.circular(4)),
        // 图标保持 13px 的紧凑视觉，命中区至少 28×28。
        child: ConstrainedBox(
          constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
          child: Center(
            widthFactor: 1,
            heightFactor: 1,
            child: Padding(
              padding: EdgeInsets.all(widget.padding),
              child: Icon(
                _copied ? Icons.check_rounded : Icons.content_copy_rounded,
                size: 13,
                color: _copied
                    ? context.colors.primary
                    : context.colors.onSurfaceVariant,
              ),
            ),
          ),
        ),
      ),
    );
  }
}
