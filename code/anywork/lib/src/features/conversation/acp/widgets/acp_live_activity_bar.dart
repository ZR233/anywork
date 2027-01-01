import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../timeline/widgets/conversation_activity_bar.dart';
import '../../timeline/widgets/conversation_activity_viewport.dart';
import '../../timeline/widgets/work_group_activity_header.dart';
import '../state/acp_view_state.dart';
import 'acp_assistant_blocks_view.dart';
import 'acp_content_block_view.dart';

/// 输入区上方唯一的实时位置。
///
/// 等待、思考、工具、工具之间的空档和流式回答共用同一顶行几何：会话仍在工作时
/// 这里始终只有一行，标题变化不换外壳、不另起一行；展开详情与流式正文只在有界
/// 区域内增长。
class AcpLiveActivityBar extends StatelessWidget {
  const AcpLiveActivityBar({super.key, this.child, this.scrollable = false});

  final Widget? child;
  final bool scrollable;

  @override
  Widget build(BuildContext context) {
    final bar = ConversationActivityBar(
      key: const ValueKey('acp-live-activity'),
      children: [child ?? const _AcpWaitingHeader()],
    );
    return scrollable ? ConversationActivityViewport(child: bar) : bar;
  }
}

class _AcpWaitingHeader extends StatelessWidget {
  const _AcpWaitingHeader();

  @override
  Widget build(BuildContext context) => WorkGroupActivityHeader(
    key: const ValueKey('acp-live-waiting'),
    label: context.l10n.acpLiveWaitingResponse,
    icon: Icons.more_horiz_rounded,
    expandable: false,
    expanded: false,
  );
}

/// 流式正文的实时外壳：复用 Native [ConversationResponseView] 的顶行与有界正文。
class AcpLiveResponseView extends StatelessWidget {
  const AcpLiveResponseView({
    super.key,
    required this.item,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
  });

  final AcpTimelineAssistantMessage item;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  Widget build(BuildContext context) => ConversationResponseView(
    child: AcpAssistantBlocksView(
      id: item.id,
      blocks: item.blocks,
      isSafeLink: isSafeLink,
      onOpenLink: onOpenLink,
      imageBuilder: imageBuilder,
      onOpenMarkdownResource: onOpenMarkdownResource,
    ),
  );
}
