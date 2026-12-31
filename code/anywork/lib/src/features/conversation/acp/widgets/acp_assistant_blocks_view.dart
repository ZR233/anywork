import 'package:material_ui/material_ui.dart';

import '../state/acp_view_state.dart';
import 'acp_content_block_view.dart';

/// 助手正文的唯一块级呈现入口：历史正文与实时流式正文共用同一渲染。
class AcpAssistantBlocksView extends StatelessWidget {
  const AcpAssistantBlocksView({
    super.key,
    required this.id,
    required this.blocks,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
  });

  final String id;
  final List<AcpContentBlockPresentation> blocks;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    mainAxisSize: MainAxisSize.min,
    children: [
      for (var i = 0; i < blocks.length; i++) ...[
        if (i > 0) const SizedBox(height: 10),
        AcpContentBlockView(
          id: '$id:$i',
          block: blocks[i],
          isSafeLink: isSafeLink,
          onOpenLink: onOpenLink,
          imageBuilder: imageBuilder,
          onOpenMarkdownResource: onOpenMarkdownResource,
        ),
      ],
    ],
  );
}
