import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_code_block.dart';
import '../state/patch_presentation.dart';
import 'timeline_copy_path_button.dart';
import 'timeline_resource_range_view.dart';

/// Restores the structured diff where the loaded bytes establish its shape.
class TimelinePatchWindow extends StatefulWidget {
  const TimelinePatchWindow(String text, {super.key})
    : page = null,
      _inlineText = text;

  const TimelinePatchWindow.page(TimelineResourcePage this.page, {super.key})
    : _inlineText = null;

  final TimelineResourcePage? page;
  final String? _inlineText;

  @override
  State<TimelinePatchWindow> createState() => _TimelinePatchWindowState();
}

class _TimelinePatchWindowState extends State<TimelinePatchWindow> {
  late TimelinePatchPage _projection = _project();

  TimelinePatchPage _project([TimelinePatchContinuation? continuation]) =>
      projectTimelinePatchPage(
        widget.page?.text ?? widget._inlineText!,
        first: (widget.page?.start ?? 0) == 0,
        eof: widget.page?.eof ?? true,
        previous: continuation,
      );

  @override
  void didUpdateWidget(TimelinePatchWindow oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.page == widget.page &&
        oldWidget._inlineText == widget._inlineText) {
      return;
    }
    final contiguous =
        widget.page != null && oldWidget.page?.end == widget.page?.start;
    _projection = _project(contiguous ? _projection.continuation : null);
  }

  @override
  Widget build(BuildContext context) {
    final (:leading, :document, :trailing, continuation: _) = _projection;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (leading.isNotEmpty)
          StudioCodeBlock(text: leading, showCopyButton: false),
        if (document != null) TimelinePatchDiffView(document: document),
        if (trailing.isNotEmpty)
          StudioCodeBlock(text: trailing, showCopyButton: false),
      ],
    );
  }
}

/// 按文件与片段呈现请求中的修改：新增整行绿底 `+`、删除整行红底 `-`、
/// 上下文中性底；行背景铺满代码面板并在长行横滚时跟随内容宽度，正文
/// 保持可选择复制，片段之间用中性省略分隔，不虚构原文件行号。
class TimelinePatchDiffView extends StatelessWidget {
  const TimelinePatchDiffView({
    required this.document,
    this.softWrap = false,
    this.margin = const EdgeInsets.only(top: 8),
    this.backgroundColor,
    this.border,
    super.key,
  });

  final TimelinePatchDocument document;
  final bool softWrap;
  final EdgeInsetsGeometry margin;
  final Color? backgroundColor;
  final BoxBorder? border;

  @override
  Widget build(BuildContext context) {
    final sections = <Widget>[];
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final additionBackground = isDark ? _darkAddition : _lightAddition;
    final deletionBackground = isDark ? _darkDeletion : _lightDeletion;
    final additionMarker = isDark ? _darkAdditionMarker : _lightAdditionMarker;
    final deletionMarker = isDark ? _darkDeletionMarker : _lightDeletionMarker;
    final codeStyle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurface,
      fontFamily: studioCodeFontFamily,
      height: 1.5,
    );
    for (var fileIndex = 0; fileIndex < document.files.length; fileIndex++) {
      final file = document.files[fileIndex];
      if (fileIndex > 0) sections.add(const SizedBox(height: 12));
      sections.add(
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 6),
          child: _fileHeader(context, file),
        ),
      );
      sections.add(const SizedBox(height: 4));
      for (var chunkIndex = 0; chunkIndex < file.chunks.length; chunkIndex++) {
        final chunk = file.chunks[chunkIndex];
        if (chunkIndex > 0) sections.add(_chunkDivider(context));
        if (chunk.context case final header? when header.isNotEmpty) {
          sections.add(
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 6),
              child: Text(
                header,
                style: codeStyle?.copyWith(
                  color: context.colors.onSurfaceVariant,
                  fontStyle: FontStyle.italic,
                ),
              ),
            ),
          );
        }
        for (final line in chunk.lines) {
          sections.add(
            _lineRow(
              context,
              line,
              codeStyle,
              additionBackground,
              additionMarker,
              deletionBackground,
              deletionMarker,
            ),
          );
        }
      }
    }
    return Container(
      width: double.infinity,
      margin: margin,
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: backgroundColor ?? context.colors.surfaceContainerLow,
        borderRadius: const BorderRadius.all(Radius.circular(8)),
        border: border,
      ),
      child: LayoutBuilder(
        builder: (context, constraints) {
          if (softWrap) {
            final content = Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: sections,
            );
            return SelectionContainer.maybeOf(context) == null
                ? SelectionArea(child: content)
                : content;
          }
          // 行背景至少铺满可见面板；内容更长时随横滚一起延展。
          final content = IntrinsicWidth(
            child: ConstrainedBox(
              constraints: BoxConstraints(minWidth: constraints.maxWidth),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: sections,
              ),
            ),
          );
          final scrolled = SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: content,
          );
          // 已处于文档级选择容器时加入同一选择；否则建立独立跨行选择区。
          return SelectionContainer.maybeOf(context) == null
              ? SelectionArea(child: scrolled)
              : scrolled;
        },
      ),
    );
  }

  Widget _fileHeader(BuildContext context, TimelinePatchFile file) {
    final l10n = context.l10n;
    final (label, color) = switch (file.op) {
      TimelinePatchFileOp.add => (
        l10n.timelinePatchFileAdd,
        _markerColor(context, true),
      ),
      TimelinePatchFileOp.update => (
        l10n.timelinePatchFileUpdate,
        context.colors.primary,
      ),
      TimelinePatchFileOp.delete => (
        l10n.timelinePatchFileDelete,
        _markerColor(context, false),
      ),
    };
    final opBadge = Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.14),
        borderRadius: const BorderRadius.all(Radius.circular(6)),
      ),
      child: Text(
        label,
        style: context.text.labelSmall?.copyWith(
          color: color,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
    final pathText = Text(
      file.moveTo == null ? file.path : '${file.path} → ${file.moveTo}',
      overflow: softWrap ? null : TextOverflow.ellipsis,
      maxLines: softWrap ? null : 1,
      style: context.text.labelSmall?.copyWith(
        color: context.colors.onSurface,
        fontWeight: FontWeight.w600,
        fontFamily: studioCodeFontFamily,
      ),
    );
    final additions = file.additions;
    final deletions = file.deletions;
    final statBadge = additions > 0 || deletions > 0
        ? TimelineDiffStatBadge(additions: additions, deletions: deletions)
        : null;
    final copyButton = TimelineCopyPathButton(path: file.moveTo ?? file.path);

    if (softWrap) {
      return Wrap(
        spacing: 6,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [opBadge, pathText, ?statBadge, copyButton],
      );
    }
    return Row(
      children: [
        opBadge,
        const SizedBox(width: 6),
        Expanded(child: pathText),
        if (statBadge != null) ...[const SizedBox(width: 8), statBadge],
        const SizedBox(width: 4),
        copyButton,
      ],
    );
  }

  Widget _chunkDivider(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Center(
        child: Text(
          '⋯',
          style: context.text.labelSmall?.copyWith(
            color: context.colors.onSurfaceVariant,
          ),
        ),
      ),
    );
  }

  Widget _lineRow(
    BuildContext context,
    TimelinePatchLine line,
    TextStyle? codeStyle,
    Color additionBackground,
    Color additionMarker,
    Color deletionBackground,
    Color deletionMarker,
  ) {
    final (marker, background, markerStyle) = switch (line.kind) {
      TimelinePatchLineKind.addition => (
        '+',
        additionBackground,
        codeStyle?.copyWith(color: additionMarker, fontWeight: FontWeight.w600),
      ),
      TimelinePatchLineKind.deletion => (
        '-',
        deletionBackground,
        codeStyle?.copyWith(color: deletionMarker, fontWeight: FontWeight.w600),
      ),
      TimelinePatchLineKind.context => (' ', null, codeStyle),
    };
    Widget row = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 6),
      child: Text.rich(
        TextSpan(
          children: [
            TextSpan(text: '$marker ', style: markerStyle),
            TextSpan(text: line.text),
          ],
        ),
        style: codeStyle,
      ),
    );
    // 行背景铺满面板宽度；上下文行保持中性面板底色。
    return background == null ? row : ColoredBox(color: background, child: row);
  }

  Color _markerColor(BuildContext context, bool addition) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    return isDark
        ? (addition ? _darkAdditionMarker : _darkDeletionMarker)
        : (addition ? _lightAdditionMarker : _lightDeletionMarker);
  }
}

/// 等宽对齐展示统一补丁的新增与删除行数统计（`+N -M`）。
class TimelineDiffStatBadge extends StatelessWidget {
  const TimelineDiffStatBadge({
    super.key,
    required this.additions,
    required this.deletions,
  });

  final int additions;
  final int deletions;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final addColor = isDark ? _darkAdditionMarker : _lightAdditionMarker;
    final delColor = isDark ? _darkDeletionMarker : _lightDeletionMarker;
    final baseStyle = context.text.labelSmall?.copyWith(
      fontFamily: studioCodeFontFamily,
      fontWeight: FontWeight.w600,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    return Semantics(
      container: true,
      label: l10n.timelineDiffStatLabel(additions, deletions),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (additions > 0)
            Text('+$additions', style: baseStyle?.copyWith(color: addColor)),
          if (additions > 0 && deletions > 0) const SizedBox(width: 4),
          if (deletions > 0)
            Text('-$deletions', style: baseStyle?.copyWith(color: delColor)),
        ],
      ),
    );
  }
}

const _lightAddition = Color(0x24388E3C);
const _lightAdditionMarker = Color(0xFF1B5E20);
const _lightDeletion = Color(0x24D32F2F);
const _lightDeletionMarker = Color(0xFFB71C1C);
const _darkAddition = Color(0x3D66BB6A);
const _darkAdditionMarker = Color(0xFF81C784);
const _darkDeletion = Color(0x42EF5350);
const _darkDeletionMarker = Color(0xFFE57373);
