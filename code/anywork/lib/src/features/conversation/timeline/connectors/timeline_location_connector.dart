import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/local_file_dialogs.dart';
import '../../../../shared/widgets/attachment_display.dart';
import '../widgets/timeline_attachments_view.dart';

/// Reads the current backend projection for an exact historical attachment.
/// Display paths never grant local file access.
class TimelineLocationConnector extends StatefulWidget {
  const TimelineLocationConnector({
    super.key,
    required this.attachment,
    required this.filename,
    required this.readLocation,
    required this.isActive,
    this.compact = false,
    this.actionOnly = false,
  });
  final ThreadAttachmentView attachment;
  final String filename;
  final Future<AttachmentLocationView?> Function() readLocation;
  final bool Function() isActive;
  final bool compact;
  final bool actionOnly;
  @override
  State<TimelineLocationConnector> createState() => _LocationState();
}

class _LocationState extends State<TimelineLocationConnector> {
  late Future<AttachmentLocationView?> _location;
  bool _busy = false;
  bool _revealFailed = false;

  bool get _usesPillActions => widget.compact || widget.actionOnly;

  String? _verifiedLocalPath(AttachmentLocationView? location) =>
      _usesPillActions || location?.domain == AttachmentDomain.host
      ? location?.localPath
      : null;

  @override
  void initState() {
    super.initState();
    _load();
  }

  void _load() {
    _revealFailed = false;
    _location = Future.sync(
      () => widget.isActive() ? widget.readLocation() : null,
    );
  }

  Future<void> _reveal() async {
    if (_busy || !widget.isActive()) return;
    setState(() {
      _busy = true;
      _revealFailed = false;
    });
    final active = widget.isActive;
    final read = widget.readLocation;
    try {
      // Recheck original backend authority immediately before the platform action.
      final location = await read();
      if (!mounted || !active()) return;
      setState(() {
        _location = Future.value(location);
      });
      final path = _verifiedLocalPath(location);
      if (path == null) return;
      await revealLocalFile(path, isActive: active);
    } catch (_) {
      if (mounted && active()) {
        setState(() => _revealFailed = true);
      }
    } finally {
      if (mounted && active()) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => FutureBuilder<AttachmentLocationView?>(
    future: _location,
    builder: (context, snapshot) {
      if (!widget.isActive()) return const SizedBox.shrink();
      final location = snapshot.data;
      final checking = snapshot.connectionState != ConnectionState.done;
      final domain =
          location?.domain ??
          (widget.attachment.storage as LocationAttachmentStorage).domain;
      final canReveal =
          !checking &&
          !snapshot.hasError &&
          !_busy &&
          _verifiedLocalPath(location) != null;
      final status = _revealFailed
          ? context.l10n.attachmentLocationRevealFailed
          : snapshot.hasError
          ? context.l10n.attachmentLocationQueryFailed
          : !checking && location?.localPath == null
          ? context.l10n.attachmentLocationUnreachable
          : null;
      if (_usesPillActions) {
        final action = canReveal
            ? IconButton(
                tooltip: context.l10n.attachmentLocate,
                onPressed: _reveal,
                visualDensity: VisualDensity.compact,
                icon: const Icon(Icons.folder_open_outlined, size: 18),
              )
            : snapshot.hasError
            ? IconButton(
                tooltip: context.l10n.sidebarRetry,
                onPressed: () => setState(_load),
                visualDensity: VisualDensity.compact,
                icon: const Icon(Icons.refresh, size: 18),
              )
            : null;
        if (widget.actionOnly) {
          if (status != null && (_revealFailed || snapshot.hasError)) {
            return Tooltip(
              message: status,
              child: action ?? const Icon(Icons.info_outline),
            );
          }
          return action ?? const SizedBox.shrink();
        }
        return AttachmentFilePill(
          filename: widget.filename,
          byteSize: widget.attachment.byteSize,
          icon: widget.attachment.modality == AttachmentModalityView.image
              ? Icons.image_outlined
              : null,
          status: status,
          action: action,
        );
      }
      return TimelineLocationCard(
        filename: widget.filename,
        domain: domain,
        displayPath: location?.displayPath,
        status: _revealFailed
            ? context.l10n.attachmentLocationRevealFailed
            : (checking || _busy
                  ? context.l10n.attachmentLocationChecking
                  : snapshot.hasError
                  ? context.l10n.attachmentLocationQueryFailed
                  : location?.localPath == null
                  ? context.l10n.attachmentLocationUnreachable
                  : null),
        onReveal: canReveal ? _reveal : null,
        onRetry: snapshot.hasError ? () => setState(_load) : null,
      );
    },
  );
}
