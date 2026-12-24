import 'dart:async';

import 'package:material_ui/material_ui.dart';

/// Transient platform errors belong to the visible input, not the saved draft
/// or the app-wide snackbar queue.
mixin ComposerNotice<T extends StatefulWidget> on State<T> {
  OverlayEntry? _notice;
  Timer? _noticeTimer;

  void showComposerNotice(String message) {
    if (!mounted || _notice != null) return;
    final overlay = Overlay.maybeOf(context);
    if (overlay == null) return;
    final theme = Theme.of(context);
    final notice = OverlayEntry(
      builder: (_) => Positioned(
        bottom: 12,
        left: 12,
        right: 12,
        child: SafeArea(
          top: false,
          child: IgnorePointer(
            child: Align(
              alignment: Alignment.bottomCenter,
              child: Material(
                color: theme.colorScheme.inverseSurface,
                borderRadius: BorderRadius.circular(8),
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 8,
                  ),
                  child: Semantics(
                    liveRegion: true,
                    child: Text(
                      message,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.bodySmall?.copyWith(
                        color: theme.colorScheme.onInverseSurface,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
    overlay.insert(notice);
    _notice = notice;
    _noticeTimer = Timer(const Duration(seconds: 3), retireComposerNotice);
  }

  void retireComposerNotice() {
    _noticeTimer?.cancel();
    _noticeTimer = null;
    final notice = _notice;
    _notice = null;
    notice?.remove();
    notice?.dispose();
  }

  @override
  void dispose() {
    retireComposerNotice();
    super.dispose();
  }
}
