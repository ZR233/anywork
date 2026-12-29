import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_code_block.dart';
import '../../timeline/tools/items/acp/acp_tool_details_scope.dart';
import '../../timeline/widgets/timeline_activity_row.dart';
import '../../timeline/widgets/work_group_member_view.dart';
import '../state/acp_timeline_row.dart';
import '../state/acp_view_state.dart';
import 'acp_content_block_view.dart';

/// Adapts ACP display values, without manufacturing a Native timeline event.
class AcpWorkGroupMemberView extends StatelessWidget {
  const AcpWorkGroupMemberView({
    required this.item,
    this.hostEchoes = const [],
    this.activityHeader = false,
    this.initiallyExpanded = false,
    this.storageScope,
    this.isSafeLink,
    this.onOpenLink,
    this.imageBuilder,
    this.onOpenMarkdownResource,
    super.key,
  });

  final AcpTimelineItemPresentation item;
  final List<AcpTimelineToolCallItem> hostEchoes;
  final bool activityHeader;
  final bool initiallyExpanded;
  final String? storageScope;
  final bool Function(String url)? isSafeLink;
  final ValueChanged<String>? onOpenLink;
  final AcpImageWidgetBuilder? imageBuilder;
  final void Function(String uri, String text)? onOpenMarkdownResource;

  @override
  Widget build(BuildContext context) {
    final storage = PageStorage.maybeOf(context);
    final storageId = ('acp-member-expanded', storageScope, item.id);
    final stored = storage?.readState(context, identifier: storageId) as bool?;
    void remember(bool expanded) =>
        storage?.writeState(context, expanded, identifier: storageId);

    return switch (item) {
      AcpTimelineToolCallItem(
        hostMember: final member?,
        :final forwardedCalls,
      ) =>
        WorkGroupMemberView(
          member: member,
          forwardedCalls: forwardedCalls,
          additionalContentBuilder: hostEchoes.isEmpty ? null : _originalEchoes,
          isLive: true,
          initiallyExpanded: stored ?? initiallyExpanded,
          onExpansionChanged: remember,
        ),
      final AcpTimelineToolCallItem tool => AcpToolDetailsScope(
        cardKey: ValueKey(AcpViewKeyValues.toolCard(tool.toolCallId)),
        locations: tool.locations,
        terminals: tool.terminals,
        diffs: tool.diffs,
        contentBlocksBuilder: tool.contentBlocks.isEmpty
            ? null
            : (_) => [
                for (final (i, block) in tool.contentBlocks.indexed)
                  _block('${tool.id}:content:$i', block),
              ],
        child: WorkGroupMemberView.presented(
          // A first late diff updates the default; a saved choice still wins.
          key: ValueKey((tool.id, tool.diffs.isNotEmpty)),
          presentedTool: tool.tool,
          initiallyExpanded:
              stored ?? (initiallyExpanded || tool.diffs.isNotEmpty),
          onExpansionChanged: remember,
        ),
      ),
      final AcpTimelineThoughtItem thought => WorkGroupMemberView.presented(
        presentedReasoning: (
          summary: acpThoughtSummary(thought),
          body: _thoughtBody(context, thought),
          active: thought.active,
          activityHeader: activityHeader,
        ),
        initiallyExpanded: stored ?? initiallyExpanded,
        onExpansionChanged: remember,
      ),
      _ => throw ArgumentError.value(item, 'item', 'Not a work group member'),
    };
  }

  Widget _originalEchoes(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      for (final echo in hostEchoes)
        TimelineActivityDisclosure(
          key: ValueKey('acp-tool-raw-payload:${echo.id}'),
          titleBuilder: (_, expanded) => TimelineActivityRow(
            icon: Icons.data_object_outlined,
            label: context.l10n.acpToolRawPayloadToggle,
            expanded: expanded,
          ),
          children: [
            StudioCodeBlock(
              text: echo.tool.arguments,
              language: context.l10n.timelineToolArguments,
              horizontalScroll: false,
            ),
            StudioCodeBlock(
              text: echo.tool.output,
              language: context.l10n.timelineToolOutput,
              horizontalScroll: false,
            ),
            for (final block in echo.contentBlocks)
              if (block case AcpTextBlockPresentation(:final text)
                  when text != echo.tool.output)
                StudioCodeBlock(text: text, horizontalScroll: false),
          ],
        ),
    ],
  );

  Widget? _thoughtBody(BuildContext context, AcpTimelineThoughtItem thought) {
    final blocks = [
      for (final (index, block) in thought.blocks.indexed)
        if (block is! AcpTextBlockPresentation || block.text.trim().isNotEmpty)
          _block(
            '${thought.id}:$index',
            block,
            textStyle: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
              height: 1.55,
            ),
          ),
    ];
    return blocks.isEmpty
        ? null
        : Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            spacing: 8,
            children: blocks,
          );
  }

  Widget _block(
    String id,
    AcpContentBlockPresentation block, {
    TextStyle? textStyle,
  }) => AcpContentBlockView(
    id: id,
    block: block,
    isSafeLink: isSafeLink ?? _safeWebLink,
    onOpenLink: onOpenLink,
    imageBuilder: imageBuilder,
    onOpenMarkdownResource: onOpenMarkdownResource,
    textStyle: textStyle,
  );
}

bool _safeWebLink(String value) {
  final uri = Uri.tryParse(value.trim());
  return uri != null &&
      uri.host.isNotEmpty &&
      const {'http', 'https'}.contains(uri.scheme.toLowerCase());
}
