/// Native 补丁与 ACP 结构化文件差异的展示模型。
///
/// 只消费请求里的修改片段事实，不读取工作区文件、不计算第二份差异、
/// 不推断原文件行号；解析失败由调用方保留可读原文。
enum TimelinePatchLineKind { addition, deletion, context }

enum TimelinePatchFileOp { add, update, delete }

final class TimelinePatchLine {
  const TimelinePatchLine({required this.kind, required this.text});

  /// 不含 `+`/`-`/前导空格控制前缀的正文，保留原始缩进与空行。
  final String text;
  final TimelinePatchLineKind kind;
}

final class TimelinePatchChunk {
  const TimelinePatchChunk({required this.context, required this.lines});

  /// `@@ <search context>` 的定位文本；裸 `@@` 与无头片段为 null。
  final String? context;
  final List<TimelinePatchLine> lines;
}

final class TimelinePatchFile {
  const TimelinePatchFile({
    required this.op,
    required this.path,
    this.moveTo,
    required this.chunks,
  });

  final TimelinePatchFileOp op;
  final String path;
  final String? moveTo;
  final List<TimelinePatchChunk> chunks;

  int get additions {
    var count = 0;
    for (final chunk in chunks) {
      for (final line in chunk.lines) {
        if (line.kind == TimelinePatchLineKind.addition) count++;
      }
    }
    return count;
  }

  int get deletions {
    var count = 0;
    for (final chunk in chunks) {
      for (final line in chunk.lines) {
        if (line.kind == TimelinePatchLineKind.deletion) count++;
      }
    }
    return count;
  }
}

final class TimelinePatchDocument {
  const TimelinePatchDocument({required this.files});

  final List<TimelinePatchFile> files;

  int get additions {
    var count = 0;
    for (final file in files) {
      count += file.additions;
    }
    return count;
  }

  int get deletions {
    var count = 0;
    for (final file in files) {
      count += file.deletions;
    }
    return count;
  }

  bool get hasChanges => additions > 0 || deletions > 0;
}

const _beginPatch = '*** Begin Patch';
const _endPatch = '*** End Patch';
const _addFile = '*** Add File: ';
const _updateFile = '*** Update File: ';
const _deleteFile = '*** Delete File: ';
const _moveTo = '*** Move to: ';
const _domainHeader = '*** Domain: ';
const _eofMarker = '*** End of File';

/// 解析 Codex 风格补丁为片段展示模型。
///
/// 补丁块可以使用工具支持的 EOF heredoc 外壳。块首尾必须是
/// `*** Begin Patch` 和 `*** End Patch`；控制标记一律顶格，缩进的标记行按源码内容
/// 处理，不做全局扫描或吞掉块外文本。结构不完整或含不支持语法时返回
/// null，由调用方保留可读原文。
TimelinePatchDocument? parseTimelinePatch(String raw) {
  final text = raw.trim();
  if (text.isEmpty) return null;
  final lines = [
    for (final line in text.split('\n'))
      line.endsWith('\r') ? line.substring(0, line.length - 1) : line,
  ];
  var begin = 0;
  var end = lines.length - 1;
  var wrapper = lines.first.trim();
  if (wrapper.startsWith('apply_patch ')) {
    wrapper = wrapper.substring('apply_patch '.length).trimLeft();
  }
  if (const {'<<EOF', "<<'EOF'", '<<"EOF"'}.contains(wrapper)) {
    if (lines.last.trimRight() != 'EOF') return null;
    begin++;
    end--;
    while (begin < end && lines[begin].trim().isEmpty) {
      begin++;
    }
  }
  if (begin >= end ||
      lines[begin].trimRight() != _beginPatch ||
      lines[end].trimRight() != _endPatch) {
    return null;
  }
  final body = lines.sublist(begin + 1, end);
  var index = 0;
  if (body.isNotEmpty && body[index].startsWith(_domainHeader)) {
    final domain = body[index].substring(_domainHeader.length);
    if (!RegExp(r'^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$').hasMatch(domain)) {
      return null;
    }
    index++;
  }
  final files = <TimelinePatchFile>[];
  while (index < body.length) {
    final line = body[index];
    if (line.trim().isEmpty) {
      index++;
      continue;
    }
    if (line.startsWith(_addFile)) {
      final path = line.substring(_addFile.length);
      if (path.trim().isEmpty) return null;
      index++;
      final linesToAdd = <TimelinePatchLine>[];
      while (index < body.length && body[index].startsWith('+')) {
        linesToAdd.add(
          TimelinePatchLine(
            kind: TimelinePatchLineKind.addition,
            text: body[index].substring(1),
          ),
        );
        index++;
      }
      files.add(
        TimelinePatchFile(
          op: TimelinePatchFileOp.add,
          path: path,
          chunks: [TimelinePatchChunk(context: null, lines: linesToAdd)],
        ),
      );
    } else if (line.startsWith(_deleteFile)) {
      final path = line.substring(_deleteFile.length);
      if (path.trim().isEmpty) return null;
      files.add(
        TimelinePatchFile(
          op: TimelinePatchFileOp.delete,
          path: path,
          chunks: const [],
        ),
      );
      index++;
    } else if (line.startsWith(_updateFile)) {
      final path = line.substring(_updateFile.length);
      if (path.trim().isEmpty) return null;
      index++;
      String? moveTo;
      if (index < body.length && body[index].startsWith(_moveTo)) {
        moveTo = body[index].substring(_moveTo.length);
        if (moveTo.trim().isEmpty) return null;
        index++;
      }
      final chunks = <TimelinePatchChunk>[];
      while (index < body.length) {
        final candidate = body[index];
        if (candidate.trim().isEmpty) {
          index++;
          continue;
        }
        if (candidate.startsWith('*** ')) break;
        final chunk = _parseChunk(body, index);
        if (chunk == null) return null;
        chunks.add(chunk.$1);
        index += chunk.$2;
      }
      if (chunks.isEmpty && moveTo == null) return null;
      files.add(
        TimelinePatchFile(
          op: TimelinePatchFileOp.update,
          path: path,
          moveTo: moveTo,
          chunks: chunks,
        ),
      );
    } else {
      return null;
    }
  }
  if (files.isEmpty) return null;
  return TimelinePatchDocument(files: files);
}

/// 解析一个 update 片段：可选顶格 `@@ [context]` 头 + 至少一行修改；
/// 返回 null 表示语法不受支持或片段为空。
(TimelinePatchChunk, int)? _parseChunk(List<String> body, int start) {
  var index = start;
  final header = body[index];
  String? context;
  if (header.startsWith('@@')) {
    final trimmed = header.trim();
    if (trimmed == '@@') {
      context = null;
      index++;
    } else if (trimmed.startsWith('@@ -')) {
      // unified diff 的 `@@ -1,2 +3,4` 范围头不受支持。
      return null;
    } else if (trimmed.startsWith('@@ ')) {
      context = trimmed.substring(3).trim();
      if (context.isEmpty) context = null;
      index++;
    } else {
      // `@@xyz` 等非协议片段头形态不受支持。
      return null;
    }
  }
  final lines = <TimelinePatchLine>[];
  while (index < body.length) {
    final line = body[index];
    if (line.trimRight() == _eofMarker) {
      index++;
      break;
    }
    if (line.startsWith('*** ') || line.startsWith('@@')) break;
    if (line.startsWith('+')) {
      lines.add(
        TimelinePatchLine(
          kind: TimelinePatchLineKind.addition,
          text: line.substring(1),
        ),
      );
    } else if (line.startsWith('-')) {
      lines.add(
        TimelinePatchLine(
          kind: TimelinePatchLineKind.deletion,
          text: line.substring(1),
        ),
      );
    } else {
      lines.add(
        TimelinePatchLine(
          kind: TimelinePatchLineKind.context,
          text: line.startsWith(' ') ? line.substring(1) : line,
        ),
      );
    }
    index++;
  }
  if (lines.isEmpty) return null;
  return (TimelinePatchChunk(context: context, lines: lines), index - start);
}

// Only the last verified file identity crosses a page boundary. No prior
// resource bytes are retained by this projection.
typedef TimelinePatchContinuation = ({
  TimelinePatchFileOp op,
  String path,
  String? moveTo,
  bool splitLine,
});

typedef TimelinePatchPage = ({
  String leading,
  TimelinePatchDocument? document,
  String trailing,
  TimelinePatchContinuation? continuation,
});

/// Projects intact lines from a bounded, contiguous patch page. Framing is
/// parser-only: it is never displayed or substituted for the copied bytes.
TimelinePatchPage projectTimelinePatchPage(
  String text, {
  required bool first,
  required bool eof,
  TimelinePatchContinuation? previous,
}) {
  TimelinePatchPage raw({TimelinePatchContinuation? continuation}) =>
      (leading: text, document: null, trailing: '', continuation: continuation);

  if (first && eof) {
    final document = parseTimelinePatch(text);
    return document == null
        ? raw()
        : (leading: '', document: document, trailing: '', continuation: null);
  }
  if (first) {
    // A wrapped patch is only interpreted when its closing wrapper is loaded.
    if (!text.startsWith('$_beginPatch\n') &&
        !text.startsWith('$_beginPatch\r\n')) {
      return raw();
    }
  } else if (previous == null) {
    // An arbitrary byte offset cannot establish either a file or a line start.
    return raw();
  }

  var start = 0;
  if (previous?.splitLine == true) {
    final newline = text.indexOf('\n');
    if (newline < 0) return raw(continuation: eof ? null : previous);
    start = newline + 1;
  }
  final end = eof ? text.length : text.lastIndexOf('\n') + 1;
  if (start >= end) return raw();
  final complete = text.substring(start, end);
  final trailing = text.substring(end);
  final containsEnd =
      complete.trimRight().endsWith('\n$_endPatch') ||
      complete.trimRight() == _endPatch;

  final prefix = first ? '' : _patchPagePrefix(previous!, complete);
  final document = parseTimelinePatch(
    '$prefix$complete${!eof && !containsEnd ? _endPatch : ''}',
  );
  if (document == null) return raw();

  final file = document.files.last;
  final knownTail =
      trailing.isEmpty ||
      switch (file.op) {
        TimelinePatchFileOp.add => trailing.startsWith('+'),
        TimelinePatchFileOp.update =>
          trailing.startsWith('+') ||
              trailing.startsWith('-') ||
              trailing.startsWith(' '),
        TimelinePatchFileOp.delete => false,
      };
  final continuation =
      !eof &&
          !containsEnd &&
          knownTail &&
          !complete.trimRight().endsWith('\n$_eofMarker')
      ? (
          op: file.op,
          path: file.path,
          moveTo: file.moveTo,
          splitLine: trailing.isNotEmpty,
        )
      : null;
  return (
    leading: text.substring(0, start),
    document: document,
    trailing: trailing,
    continuation: continuation,
  );
}

String _patchPagePrefix(TimelinePatchContinuation previous, String complete) {
  if (complete.startsWith(_addFile) ||
      complete.startsWith(_updateFile) ||
      complete.startsWith(_deleteFile)) {
    return '$_beginPatch\n';
  }
  final header = switch (previous.op) {
    TimelinePatchFileOp.add => _addFile,
    TimelinePatchFileOp.update => _updateFile,
    TimelinePatchFileOp.delete => _deleteFile,
  };
  final move = previous.moveTo;
  return '$_beginPatch\n$header${previous.path}\n'
      '${move == null ? '' : '$_moveTo$move\n'}';
}
