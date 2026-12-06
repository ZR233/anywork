import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../connectors/timeline_media_connector.dart';
import '../connectors/timeline_resource_reader.dart';
import '../state/chat_item_presentation.dart';
import '../view_models/timeline_view_model.dart';
import 'live_status_surface_view.dart';
import 'live_status_view_model.dart';

/// 底部实时状态栏薄连接层：直接将 [LiveStatusViewModel] 投影出的状态传入纯视图组件。
class LiveStatusBar extends ConsumerWidget {
  const LiveStatusBar({required this.threadId, this.bodyBuilder, super.key});

  final String threadId;
  final Widget Function(String id, String text)? bodyBuilder;

  Widget _buildAttachment(ChatItemPresentation item) =>
      _LiveStatusAttachments(threadId: threadId, item: item);

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final view = ref.watch(liveStatusViewModelProvider(threadId));
    if (view == null) return const SizedBox.shrink();
    final surface = LiveStatusSurfaceView(
      viewportKey: ValueKey(threadId),
      state: view.state,
      bodyBuilder: bodyBuilder,
      attachmentBuilder: _buildAttachment,
    );
    final generation = ref.watch(
      timelineViewModelProvider(threadId)
          .select((state) => state.asData?.value?.generation),
    );
    final owner = ref.read(timelineSessionOwnerProvider);
    final lease = owner.lease(threadId);
    if (lease == null || generation == null) return surface;
    return TimelineResourceScope(
      handoff: lease.resourceHandoff,
      reader: (
        identity: lease,
        generation: generation,
        isActive: () =>
            identical(owner.lease(threadId), lease) &&
            lease.canRead &&
            lease.generation == generation,
        readResourceWindow: lease.readResourceWindow,
      ),
      child: surface,
    );
  }
}

class _LiveStatusAttachments extends ConsumerWidget {
  const _LiveStatusAttachments({required this.threadId, required this.item});

  final String threadId;
  final ChatItemPresentation item;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    // Only mounted attachments observe timeline display changes, and only when
    // a Reset replaces their generation.
    final generation = ref.watch(
      timelineViewModelProvider(threadId)
          .select((state) => state.asData?.value?.generation),
    );
    final owner = ref.read(timelineSessionOwnerProvider);
    final lease = owner.lease(threadId);
    if (lease == null) return const SizedBox.shrink();

    bool isActive() =>
        identical(owner.lease(threadId), lease) &&
        lease.canRead &&
        lease.generation == generation;
    if (!isActive()) return const SizedBox.shrink();

    return TimelineAttachmentsConnector(
      key: ValueKey((lease, generation, item.id)),
      item: item,
      resources: lease.imageResources,
      readAttachment: (id) => owner.client.readAttachmentBytes(threadId, id),
      readLocation: (id) => owner.client.threadAttachmentLocation(threadId, id),
      isActive: isActive,
    );
  }
}
