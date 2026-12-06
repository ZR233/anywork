/// ACP 结构化文件差异的展示模型。
///
/// 只消费请求里的修改片段事实，不读取工作区文件、不计算第二份差异、
/// 不推断原文件行号；解析失败由调用方呈现明确的不可用提示。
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
