import 'dart:async';

import 'package:material_ui/material_ui.dart';

/// Transient platform errors belong to the visible input, not the saved draft
/// or the app-wide snackbar queue.
mixin ComposerNotice<T extends StatefulWidget> on State<T> {
  OverlayEntry? _notice;
  Timer? _noticeTimer;

  void showComposerNotice(
    String message, {
    ({String label, VoidCallback onPressed})? action,
  }) {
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
            ignoring: action == null,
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
                    child: Wrap(
                      crossAxisAlignment: WrapCrossAlignment.center,
                      spacing: 8,
                      children: [
                        Text(
                          message,
                          style: theme.textTheme.bodySmall?.copyWith(
                            color: theme.colorScheme.onInverseSurface,
                          ),
                        ),
                        if (action != null)
                          TextButton(
                            style: TextButton.styleFrom(
                              foregroundColor: theme.colorScheme.inversePrimary,
                            ),
                            onPressed: () {
                              retireComposerNotice();
                              action.onPressed();
                            },
                            child: Text(action.label),
                          ),
                      ],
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
    if (action == null || !MediaQuery.accessibleNavigationOf(context)) {
      _noticeTimer = Timer(
        Duration(seconds: action == null ? 3 : 8),
        retireComposerNotice,
      );
    }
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
