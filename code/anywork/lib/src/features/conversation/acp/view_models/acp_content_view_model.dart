import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart';
import 'package:diffutil_dart/diffutil.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../presentation/providers/client_provider.dart';
import '../../timeline/state/patch_presentation.dart';
import '../../timeline/state/timeline_file_presentation.dart';
import '../../timeline/state/tool_presentation.dart';
import '../../timeline/work_group/items/tool_member_item.dart';
import '../../timeline/tools/support/tool_status_labels.dart';
import '../state/acp_view_state.dart';
import 'acp_tool_display_identity.dart';

part 'acp_content_view_model.g.dart';

@riverpod
Future<Uint8List> acpSubmittedAttachmentPreview(
  Ref ref,
  String threadId,
  String attachmentId,
) =>
    ref.read(anyworkClientProvider).readAttachmentBytes(threadId, attachmentId);

@riverpod
Future<TimelineFilesPresentation?> acpFileDisplay(
  Ref ref,
  String threadId,
  String displayId,
) async {
  final raw = await ref
      .read(anyworkClientProvider)
      .readAcpFileDisplay(threadId, displayId);
  if (raw == null || raw.isEmpty) return null;
  return TimelineFilesPresentation.fromPayload(
    jsonDecode(raw) as Map<String, Object?>,
  );
}

const int _maxSafeExternalUrlBytes = 8 * 1024;
final RegExp _controlCharacters = RegExp(r'[\u0000-\u001F\u007F-\u009F]');

bool isSafeAcpExternalWebUrl(String value) {
  if (utf8.encode(value).length > _maxSafeExternalUrlBytes) {
    return false;
  }
  final sanitized = value.replaceAll(_controlCharacters, '');
  final uri = Uri.tryParse(sanitized);
  if (uri == null || uri.host.isEmpty) {
    return false;
  }
  final scheme = uri.scheme.toLowerCase();
  return scheme == 'http' || scheme == 'https';
}

@riverpod
Future<AcpDecodedImagePresentation> acpDecodedImage(
  Ref ref,
  AcpImagePayload image,
) async {
  final bytes = base64Decode(image.dataBase64);
  final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
  try {
    final descriptor = await ui.ImageDescriptor.encoded(buffer);
    try {
      return AcpDecodedImagePresentation(
        bytes: bytes,
        attachment: ThreadAttachmentView(
          id: image.uri ?? image.cacheKey,
          modality: AttachmentModalityView.image,
          mediaType: image.mimeType,
          byteSize: bytes.length,
          width: descriptor.width,
          height: descriptor.height,
        ),
      );
    } finally {
      descriptor.dispose();
    }
  } finally {
    buffer.dispose();
  }
}

AcpContentBlockPresentation mapAcpContentBlock(
  AcpContentBlockView content, {
  required String fallbackKey,
}) => switch (content) {
  AcpTextContentView(:final text) => AcpContentBlockPresentation.text(
    text: text,
  ),
  AcpImageContentView(:final data, :final mimeType, :final uri) =>
    AcpContentBlockPresentation.image(
      cacheKey: uri ?? fallbackKey,
      dataBase64: data,
      mimeType: mimeType,
      uri: uri,
    ),
  AcpAudioContentView(:final mimeType) => AcpContentBlockPresentation.audio(
    mimeType: mimeType,
  ),
  AcpResourceLinkView(
    :final title,
    :final name,
    :final uri,
    :final description,
    :final mimeType,
  ) =>
    AcpContentBlockPresentation.resourceLink(
      label: (title != null && title.trim().isNotEmpty) ? title : name,
      uri: uri,
      description: description,
      mimeType: mimeType,
      canOpenExternal: isSafeAcpExternalWebUrl(uri),
    ),
  AcpEmbeddedResourceView(
    resource: AcpTextResourceContentsView(
      :final uri,
      :final text,
      :final mimeType,
    ),
  ) =>
    AcpContentBlockPresentation.textResource(
      uri: uri,
      text: text,
      mimeType: mimeType,
    ),
  AcpEmbeddedResourceView(
    resource: AcpBlobResourceContentsView(
      :final uri,
      :final blob,
      :final mimeType,
    ),
  ) =>
    AcpContentBlockPresentation.blobResource(
      uri: uri,
      mimeType: mimeType,
      byteCount: _decodedBase64Length(blob),
      imageDataBase64: mimeType?.toLowerCase().startsWith('image/') == true
          ? blob
          : null,
    ),
};

int _decodedBase64Length(String encoded) {
  if (encoded.isEmpty) return 0;
  try {
    return base64Decode(encoded).length;
  } on FormatException {
    return (encoded.length * 3) ~/ 4;
  }
}

/// The message-level read used by consumers that need the visible prose.
List<AcpContentBlockPresentation> mapAcpMessageBlocks(
  AcpConversationMessageItem item, {
  required String itemId,
}) {
  final submitted = item.submittedContent;
  if (submitted != null) {
    return [
      for (final (index, block) in submitted.indexed)
        mapAcpContentBlock(block, fallbackKey: '$itemId:block:$index'),
      for (final attachment in item.submittedAttachments)
        AcpContentBlockPresentation.submittedAttachment(
          attachment: attachment,
          pending: item.run == null,
        ),
    ];
  }
  return [
    for (final (index, part) in item.parts.indexed)
      if (part.kind != AcpEntryKindView.thought)
        ..._mapAcpPartBlocks(part, itemId: '$itemId:$index'),
  ];
}

/// Adjacent text chunks within a Rust-assigned part form one Markdown document.
List<AcpContentBlockPresentation> _mapAcpPartBlocks(
  AcpConversationMessagePart part, {
  required String itemId,
}) {
  final blocks = <AcpContentBlockPresentation>[];
  var text = StringBuffer();
  var blockIndex = 0;

  void flush() {
    if (text.isEmpty) return;
    blocks.add(AcpContentBlockPresentation.text(text: text.toString()));
    text = StringBuffer();
    blockIndex++;
  }

  for (final chunk in part.chunks) {
    final content = chunk.content;
    if (content case AcpTextContentView(text: final value)) {
      text.write(value);
    } else {
      flush();
      blocks.add(
        mapAcpContentBlock(content, fallbackKey: '$itemId:block:$blockIndex'),
      );
      blockIndex++;
    }
  }
  flush();
  return blocks;
}

String summarizeThoughtBlocks(List<AcpContentBlockPresentation> blocks) {
  for (final block in blocks) {
    if (block case AcpTextBlockPresentation(:final text)) {
      for (final rawLine in text.split('\n')) {
        final cleaned = rawLine
            .replaceAll(RegExp(r'^[#*>\-\s`]+'), '')
            .replaceAll('`', '')
            .trim();
        if (cleaned.isNotEmpty) {
          return cleaned;
        }
      }
    }
  }
  return '';
}

String? _firstNonBlank(String? primary, String? fallback) {
  final first = primary?.trim();
  if (first != null && first.isNotEmpty) return first;
  final second = fallback?.trim();
  if (second != null && second.isNotEmpty) return second;
  return null;
}

/// Only adapts display values. Tool updates are already merged by the Client.
TimelineToolPresentation mapAcpToolPresentation(
  AcpToolCallId id,
  AcpToolCallUpdateFieldsView fields, {
  AcpJsonObject? meta,
}) {
  final identity = acpToolDisplayIdentity(
    name: fields.name,
    title: fields.title,
    meta: meta,
    rawInput: fields.rawInput,
  );
  final hostName = identity.hostToolName;
  final source = switch (identity.hostToolArguments?.values['input']) {
    AcpJsonString(:final value) when hostName == 'anywork_run_code' => value,
    _ => null,
  };
  return TimelineToolPresentation(
    id: id.value,
    toolCallId: id.value,
    name:
        hostName ??
        identity.literalTitle ??
        _firstNonBlank(fields.title, fields.name) ??
        id.value,
    acpHostToolName: hostName,
    acpTitleToolName: identity.titleToolName,
    acpProgramSource: source,
    presentationContract: fields.kind != null
        ? 'acp.tool.${fields.kind!.name}'
        : 'acp.tool.other',
    statusString: switch (fields.status) {
      AcpToolCallStatusView.completed => 'succeeded',
      AcpToolCallStatusView.failed => 'failed',
      AcpToolCallStatusView.pending => 'pending',
      AcpToolCallStatusView.inProgress => 'running',
      null => 'unknown',
    },
    arguments: formatAcpJsonText(fields.rawInput),
    output: formatAcpJsonText(fields.rawOutput),
    displayArguments: identity.isWrappedHostCall
        ? formatAcpJsonText(identity.hostToolArguments)
        : null,
    payload: {
      'acpInputIsObject': fields.rawInput is AcpJsonObject,
      if (source != null &&
          !identity.isWrappedHostCall &&
          identity.hostToolArguments!.values.length > 1)
        'acpExtraInput': formatAcpJsonText(
          AcpJsonObject({
            for (final entry in identity.hostToolArguments!.values.entries)
              if (entry.key != 'input') entry.key: entry.value,
          }),
        ),
      if (fields.rawOutput case AcpJsonObject(
        values: {'isError': AcpJsonBool(value: true)},
      ))
        'acpMcpError': true,
      'acpLocations': [
        for (final location
            in fields.locations ?? const <AcpToolCallLocationView>[])
          location.path,
      ],
      if (fields.title case final title?
          when title.trim().isNotEmpty &&
              title != fields.name &&
              title != hostName &&
              title != 'Run $hostName' &&
              !identity.isWrappedHostCall &&
              acpToolDisplayIdentity(
                    name: null,
                    title: title,
                    meta: null,
                  ).literalTitle ==
                  null)
        'acpTitle': title,
    },
    acpResult:
        fields.kind == AcpToolKindView.execute ||
            hostName == 'anywork_run_code' ||
            hostName == 'anywork_exec' ||
            hostName == 'anywork_exec_command'
        ? _projectAcpExecutionResult(
            fields.rawOutput,
            isHostMcp: hostName != null,
          )
        : null,
  );
}

// ACP has already distinguished objects from strings. Never parse text from a
// peer, owner observation, or an MCP text block back into JSON.
({String? text, bool isError, Map<String, String> fields})?
_projectAcpExecutionResult(AcpJsonValue? result, {required bool isHostMcp}) {
  if (result is! AcpJsonObject) return null;
  final values = result.values;
  final content = values['content'];
  if (isHostMcp && content is AcpJsonArray) {
    final blocks = content.values;
    if (!values.keys.every(const {'content', 'isError'}.contains) ||
        (values['isError'] != null && values['isError'] is! AcpJsonBool)) {
      // A mixed MCP envelope can include non-text public content. Preserve it.
      return null;
    }
    final text = <String>[];
    for (final block in blocks) {
      if (block
          case AcpJsonObject(
            values: {
              'type': AcpJsonString(value: 'text'),
              'text': AcpJsonString(value: final value),
            },
          )
          when block.values.length == 2) {
        text.add(value);
      } else {
        return null;
      }
    }
    if (text.isEmpty || text.every((line) => line.isEmpty)) return null;
    return (
      text: text.join('\n'),
      isError: switch (values['isError']) {
        AcpJsonBool(:final value) => value,
        _ => false,
      },
      fields: const {},
    );
  }

  // Compact objects of scalars are meaningful as fields. For other shapes,
  // keep the public original instead of guessing how to pick apart a tree.
  if (values.isEmpty || values.length > 8) return null;
  final fields = <String, String>{};
  for (final MapEntry(:key, :value) in values.entries) {
    if (key.trim().isEmpty ||
        key.length > 80 ||
        value is AcpJsonArray ||
        value is AcpJsonObject) {
      return null;
    }
    final text = formatAcpJsonText(value);
    if (text.length > 256 || '\n'.allMatches(text).length > 3) return null;
    fields[key] = text.isEmpty ? '""' : text;
  }
  return (text: null, isError: false, fields: Map.unmodifiable(fields));
}

AcpToolStatusKind mapAcpToolStatus(AcpToolCallStatusView? status) =>
    switch (status) {
      AcpToolCallStatusView.pending => AcpToolStatusKind.pending,
      AcpToolCallStatusView.inProgress => AcpToolStatusKind.inProgress,
      AcpToolCallStatusView.completed => AcpToolStatusKind.completed,
      AcpToolCallStatusView.failed => AcpToolStatusKind.failed,
      null => AcpToolStatusKind.unknown,
    };

String formatAcpJsonText(AcpJsonValue? value) => switch (value) {
  null => '',
  AcpJsonString(:final value) => value,
  _ => _formatAcpJsonNode(value, indent: 0),
};

String _formatAcpJsonNode(AcpJsonValue value, {required int indent}) {
  final pad = '  ' * indent;
  final nextPad = '  ' * (indent + 1);
  return switch (value) {
    AcpJsonNull() => 'null',
    AcpJsonBool(:final value) => '$value',
    AcpJsonInteger(:final value) => '$value',
    AcpJsonDecimal(:final value) => '$value',
    AcpJsonString(:final value) => jsonEncode(value),
    AcpJsonArray(:final values) =>
      values.isEmpty
          ? '[]'
          : '[\n${values.map((item) => '$nextPad${_formatAcpJsonNode(item, indent: indent + 1)}').join(',\n')}\n$pad]',
    AcpJsonObject(:final values) =>
      values.isEmpty
          ? '{}'
          : '{\n${values.entries.map((entry) => '$nextPad${jsonEncode(entry.key)}: ${_formatAcpJsonNode(entry.value, indent: indent + 1)}').join(',\n')}\n$pad}',
  };
}

const int _maxMyersDiffTotalLines = 4000;
const int _diffContextRadius = 3;

List<String> _splitDiffLines(String text) {
  if (text.isEmpty) return const [];
  return text.replaceAll('\r\n', '\n').replaceAll('\r', '\n').split('\n');
}

List<TimelinePatchChunk> _buildMyersPatchChunks(
  List<String> oldLines,
  List<String> newLines,
) {
  if (oldLines.length + newLines.length > _maxMyersDiffTotalLines) {
    return [
      TimelinePatchChunk(
        context: null,
        lines: [
          for (final line in oldLines)
            TimelinePatchLine(kind: TimelinePatchLineKind.deletion, text: line),
          for (final line in newLines)
            TimelinePatchLine(kind: TimelinePatchLineKind.addition, text: line),
        ],
      ),
    ];
  }

  final updates = calculateListDiff<String>(
    oldLines,
    newLines,
    detectMoves: false,
  ).getUpdates(batch: false);

  final removedOld = List<bool>.filled(oldLines.length, false);
  final working = List<int>.generate(oldLines.length, (i) => i);
  for (final update in updates) {
    switch (update) {
      case Remove(:final position, :final count):
        for (var i = 0; i < count; i++) {
          final originalIndex = working[position + i];
          if (originalIndex >= 0) {
            removedOld[originalIndex] = true;
          }
        }
        working.removeRange(position, position + count);
      case Insert(:final position, :final count):
        working.insertAll(position, List<int>.filled(count, -1));
      case Move():
      case Change():
        break;
    }
  }

  final allLines = <TimelinePatchLine>[];
  var oldIndex = 0;
  var newIndex = 0;
  while (oldIndex < oldLines.length || newIndex < newLines.length) {
    if (oldIndex < oldLines.length && removedOld[oldIndex]) {
      allLines.add(
        TimelinePatchLine(
          kind: TimelinePatchLineKind.deletion,
          text: oldLines[oldIndex],
        ),
      );
      oldIndex++;
      continue;
    }
    if (newIndex < working.length && working[newIndex] < 0) {
      allLines.add(
        TimelinePatchLine(
          kind: TimelinePatchLineKind.addition,
          text: newLines[newIndex],
        ),
      );
      newIndex++;
      continue;
    }
    if (oldIndex < oldLines.length && newIndex < newLines.length) {
      allLines.add(
        TimelinePatchLine(
          kind: TimelinePatchLineKind.context,
          text: newLines[newIndex],
        ),
      );
      oldIndex++;
      newIndex++;
      continue;
    }
    break;
  }

  if (allLines.isEmpty) {
    return const [];
  }

  final windows = <({int start, int end})>[];
  for (var i = 0; i < allLines.length; i++) {
    if (allLines[i].kind == TimelinePatchLineKind.context) continue;
    final start = (i - _diffContextRadius).clamp(0, allLines.length - 1);
    final end = (i + _diffContextRadius).clamp(0, allLines.length - 1);
    if (windows.isEmpty || start > windows.last.end + 1) {
      windows.add((start: start, end: end));
    } else {
      final previous = windows.removeLast();
      windows.add((start: previous.start, end: end));
    }
  }

  if (windows.isEmpty) {
    final previewCount = allLines.length > _diffContextRadius
        ? _diffContextRadius
        : allLines.length;
    return [
      TimelinePatchChunk(
        context: null,
        lines: allLines.sublist(0, previewCount),
      ),
    ];
  }

  return [
    for (final window in windows)
      TimelinePatchChunk(
        context: null,
        lines: allLines.sublist(window.start, window.end + 1),
      ),
  ];
}

TimelinePatchDocument mapAcpDiffPresentation(AcpToolDiffView diff) {
  final oldText = diff.oldText;
  final newLines = _splitDiffLines(diff.newText);
  if (oldText == null) {
    return TimelinePatchDocument(
      files: [
        TimelinePatchFile(
          op: TimelinePatchFileOp.add,
          path: diff.path,
          chunks: [
            if (newLines.isNotEmpty)
              TimelinePatchChunk(
                context: null,
                lines: [
                  for (final line in newLines)
                    TimelinePatchLine(
                      kind: TimelinePatchLineKind.addition,
                      text: line,
                    ),
                ],
              ),
          ],
        ),
      ],
    );
  }
  final oldLines = _splitDiffLines(oldText);
  return TimelinePatchDocument(
    files: [
      TimelinePatchFile(
        op: TimelinePatchFileOp.update,
        path: diff.path,
        chunks: _buildMyersPatchChunks(oldLines, newLines),
      ),
    ],
  );
}

List<AcpSlashCommandPresentation> mapAcpSlashCommands(
  List<AcpAvailableCommandView> commands,
) => [
  for (final command in commands)
    if (command.name.trim().isNotEmpty)
      AcpSlashCommandPresentation(
        name: command.name.trim(),
        description: command.description.trim(),
        inputHint: switch (command.input) {
          AcpUnstructuredCommandInputView(:final hint)
              when hint.trim().isNotEmpty =>
            hint.trim(),
          _ => null,
        },
      ),
];

String formatCompactBigIntTokens(BigInt value) {
  if (value < BigInt.from(1000)) return value.toString();
  final intVal = value.toInt();
  if (intVal >= 1000000) {
    final millions = intVal / 1000000;
    return '${millions.toStringAsFixed(millions >= 10 ? 0 : 1)}M';
  }
  final thousands = intVal / 1000;
  return '${thousands.toStringAsFixed(thousands >= 100 ? 0 : 1)}k';
}

bool hasVisibleAcpThought(AcpConversationMessagePart part) => part.chunks.any(
  (chunk) => switch (chunk.content) {
    AcpTextContentView(:final text) => text.trim().isNotEmpty,
    _ => true,
  },
);

bool hasConversationalAcpContent(List<AcpConversationContentItem> content) {
  for (final item in content) {
    switch (item) {
      case AcpConversationMessageItem(:final parts, :final operationId):
        if (operationId != null ||
            parts.any(
              (part) =>
                  part.kind != AcpEntryKindView.thought ||
                  hasVisibleAcpThought(part),
            )) {
          return true;
        }
      case AcpConversationHostToolItem():
      case AcpConversationToolItem():
        return true;
      case AcpConversationUpdateItem(:final update):
        if (isAcpTimelineUpdate(update)) {
          return true;
        }
    }
  }
  return false;
}

/// Only updates that belong in the conversation reading stream (protocol
/// notices and context compaction progress/summaries). Control-plane updates
/// (`UsageUpdate`, `AvailableCommandsUpdate`, `SessionInfoUpdate`) are owned by
/// the status bar, header, and composer.
bool isAcpTimelineUpdate(AcpSessionUpdateView update) =>
    update is AcpNoticeView ||
    update is AcpCompactionUpdateView ||
    update is AcpCompactionSummaryChunkView;

List<AcpContentBlockPresentation> _coalesceAcpContentBlocks(
  Iterable<AcpContentBlockView> rawBlocks, {
  required String itemId,
}) {
  final blocks = <AcpContentBlockPresentation>[];
  var text = StringBuffer();
  var blockIndex = 0;

  void flush() {
    if (text.isEmpty) return;
    blocks.add(AcpContentBlockPresentation.text(text: text.toString()));
    text = StringBuffer();
    blockIndex++;
  }

  for (final content in rawBlocks) {
    if (content case AcpTextContentView(text: final value)) {
      text.write(value);
    } else {
      flush();
      blocks.add(
        mapAcpContentBlock(content, fallbackKey: '$itemId:summary:$blockIndex'),
      );
      blockIndex++;
    }
  }
  flush();
  return blocks;
}

AcpUpdatePresentation? mapAcpUpdatePresentation(
  AcpSessionUpdateView update, {
  String itemId = 'update',
  List<AcpContentBlockView> extraSummaryBlocks = const [],
}) => switch (update) {
  AcpNoticeView(:final severity, :final title, :final description) =>
    AcpUpdatePresentation.notice(
      severity: switch (severity.kind) {
        AcpNoticeSeverityKindView.warning => AcpNoticeSeverityKind.warning,
        AcpNoticeSeverityKindView.error => AcpNoticeSeverityKind.error,
        AcpNoticeSeverityKindView.info ||
        AcpNoticeSeverityKindView.other => AcpNoticeSeverityKind.info,
      },
      title: title,
      description: description,
    ),
  AcpCompactionUpdateView(:final status, :final summary, :final error) => () {
    final rawSummary = <AcpContentBlockView>[
      if (summary case AcpFieldValue<List<AcpContentBlockView>>(:final value))
        ...value,
      ...extraSummaryBlocks,
    ];
    return AcpUpdatePresentation.compaction(
      status: switch (status.kind) {
        AcpCompactionStatusKindView.inProgress =>
          AcpCompactionStatusKind.inProgress,
        AcpCompactionStatusKindView.completed =>
          AcpCompactionStatusKind.completed,
        AcpCompactionStatusKindView.failed => AcpCompactionStatusKind.failed,
        AcpCompactionStatusKindView.cancelled =>
          AcpCompactionStatusKind.cancelled,
        AcpCompactionStatusKindView.other => AcpCompactionStatusKind.other,
      },
      rawStatus: status.other,
      summaryBlocks: rawSummary.isEmpty
          ? const []
          : _coalesceAcpContentBlocks(rawSummary, itemId: itemId),
      errorMessage: error is AcpFieldValue<String> ? error.value : null,
    );
  }(),
  AcpCompactionSummaryChunkView(:final content) =>
    AcpUpdatePresentation.compactionSummary(
      blocks: _coalesceAcpContentBlocks([
        content,
        ...extraSummaryBlocks,
      ], itemId: itemId),
    ),
  _ => null,
};

AcpTimelineItemPresentation mapAcpTimelineItem({
  required String threadId,
  required int index,
  int partIndex = 0,
  required AcpConversationContentItem item,
  required bool isLastAndRunning,
  List<AcpContentBlockView> extraSummaryBlocks = const [],
}) {
  final itemId = switch (item) {
    AcpConversationMessageItem(:final targetInstance, operationId: final op?) =>
      '$threadId:composer:$targetInstance:$op',
    AcpConversationToolItem(:final toolCallId) =>
      '$threadId:peer:${toolCallId.value}',
    AcpConversationHostToolItem(:final call) =>
      '$threadId:host:${call.member.callId}',
    _ => partIndex == 0 ? '$threadId:$index' : '$threadId:$index:$partIndex',
  };
  return switch (item) {
    AcpConversationMessageItem(operationId: _?) =>
      AcpTimelineItemPresentation.userMessage(
        id: itemId,
        blocks: mapAcpMessageBlocks(item, itemId: itemId),
        sessionReferences: item.sessionReferences,
      ),
    AcpConversationMessageItem(:final parts) => _mapMessagePart(
      parts[partIndex],
      itemId,
      isLastAndRunning,
    ),
    AcpConversationHostToolItem(:final call) => mapAcpHostToolItem(
      threadId,
      call,
    ),
    AcpConversationToolItem(:final toolCallId, :final fields, :final meta) =>
      () {
        final locations = <String>[
          for (final loc
              in fields.locations ?? const <AcpToolCallLocationView>[])
            '${loc.path}${loc.line == null ? '' : ':${loc.line}'}',
        ];
        final terminals = <String>[];
        final diffs = <TimelinePatchDocument>[];
        final contentBlocks = <AcpContentBlockPresentation>[];
        final displayId = extractAcpFileDisplayId(fields, meta: meta);
        final toolContents = fields.content ?? const <AcpToolCallContentView>[];
        for (var i = 0; i < toolContents.length; i++) {
          switch (toolContents[i]) {
            case AcpToolTerminalView(:final terminalId):
              terminals.add(terminalId.value);
            case final AcpToolDiffView diff:
              diffs.add(mapAcpDiffPresentation(diff));
            case AcpToolContentView(:final content):
              contentBlocks.add(
                mapAcpContentBlock(
                  content,
                  fallbackKey: '$itemId:tool:${toolCallId.value}:$i',
                ),
              );
          }
        }
        return AcpTimelineItemPresentation.toolCall(
          id: displayId == null ? itemId : '$threadId:display:$displayId',
          toolCallId: toolCallId.value,
          tool: mapAcpToolPresentation(toolCallId, fields, meta: meta),
          status: mapAcpToolStatus(fields.status),
          kindLabel: fields.kind?.name,
          rawName: fields.name,
          fileDisplayId: displayId,
          locations: locations,
          terminals: terminals,
          diffs: diffs,
          contentBlocks: contentBlocks,
        );
      }(),
    AcpConversationUpdateItem(:final update) =>
      AcpTimelineItemPresentation.sessionUpdate(
        id: itemId,
        update:
            mapAcpUpdatePresentation(
              update,
              itemId: itemId,
              extraSummaryBlocks: extraSummaryBlocks,
            ) ??
            const AcpUpdatePresentation.notice(title: ''),
      ),
  };
}

AcpTimelineItemPresentation _mapMessagePart(
  AcpConversationMessagePart part,
  String id,
  bool active,
) {
  final blocks = _mapAcpPartBlocks(part, itemId: id);
  return switch (part.kind) {
    AcpEntryKindView.user => AcpTimelineItemPresentation.userMessage(
      id: id,
      blocks: blocks,
    ),
    AcpEntryKindView.text => AcpTimelineItemPresentation.assistantMessage(
      id: id,
      completedAt: part.completedAt,
      blocks: blocks,
    ),
    AcpEntryKindView.thought => AcpTimelineItemPresentation.thought(
      id: id,
      summary: summarizeThoughtBlocks(blocks),
      blocks: blocks,
      active: active,
    ),
  };
}

AcpTimelineToolCallItem mapAcpHostToolItem(
  String threadId,
  AcpHostToolCallView call,
) {
  final member = call.member;
  final tool = workGroupToolPresentationFromMember(
    member,
    isLive: !call.historical,
  );
  final displayId = call.displayId;
  return AcpTimelineToolCallItem(
    id: displayId == null
        ? '$threadId:host:${member.callId}'
        : '$threadId:display:$displayId',
    toolCallId: member.callId,
    tool: tool,
    hostMember: member,
    fileDisplayId: displayId,
    status: isTimelineToolActive(tool.statusString)
        ? AcpToolStatusKind.inProgress
        : switch (tool.outcome) {
            null => AcpToolStatusKind.unknown,
            TimelineToolOutcome.succeeded => AcpToolStatusKind.completed,
            _ => AcpToolStatusKind.failed,
          },
  );
}
