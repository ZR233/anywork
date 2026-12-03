import 'package:anywork_client/acp_sessions.dart';

// These are presentation-only recognizers, not Host MCP routing or permission
// checks. Preserve the registered tool's own anywork_ prefix, including unknown
// tools; only the outer server namespace is removed.
const _separators = ['__', '_', ':', '/', '.', '-'];
const _toolPrefix = 'anywork_';
final _toolSuffix = RegExp(r'^[A-Za-z0-9_.-]+$');

bool _isToolName(String value) {
  if (!value.startsWith(_toolPrefix)) return false;
  final suffix = value.substring(_toolPrefix.length);
  final match = _toolSuffix.firstMatch(suffix);
  return match != null && match.end == suffix.length;
}

String? _stripSeparator(String value) {
  // Longest first: "__" is one separator, not an extra tool-name underscore.
  for (final separator in _separators) {
    if (value.startsWith(separator)) return value.substring(separator.length);
  }
  return null;
}

String? _hostToolFromName(String value) {
  var rest = value;
  if (rest.startsWith('mcp')) {
    final afterMcp = _stripSeparator(rest.substring('mcp'.length));
    if (afterMcp == null) return null;
    rest = afterMcp;
  }
  if (!rest.startsWith('anywork')) return null;
  final tool = _stripSeparator(rest.substring('anywork'.length));
  return tool != null && _isToolName(tool) ? tool : null;
}

/// Uses the Client's merged name and metadata without changing either. A title
/// can only be shortened literally; it never supplies a semantic tool identity.
({String? hostToolName, String? literalTitle}) acpToolDisplayIdentity({
  required String? name,
  required String? title,
  required AcpJsonObject? meta,
}) {
  const unchanged = (hostToolName: null, literalTitle: null);
  final flag = meta?.values['is_mcp_tool_call'];
  if (flag != null && (flag is! AcpJsonBool || !flag.value)) {
    return unchanged;
  }
  final hasName = name != null && name.trim().isNotEmpty;
  final fromName = hasName ? _hostToolFromName(name) : null;
  if (meta?.values.containsKey('mcp') ?? false) {
    final mcp = meta!.values['mcp'];
    if (mcp is! AcpJsonObject) return unchanged;
    final server = mcp.values['server'];
    final tool = mcp.values['tool'];
    if (server is! AcpJsonString ||
        server.value != 'anywork' ||
        tool is! AcpJsonString ||
        !_isToolName(tool.value) ||
        (hasName && name != tool.value && fromName != tool.value)) {
      return unchanged;
    }
    return (hostToolName: tool.value, literalTitle: null);
  }
  if (hasName) return (hostToolName: fromName, literalTitle: null);
  if (title == null) return unchanged;
  // agy emits "Run <programmatic name>". Do not search within arbitrary prose
  // or infer Native styling from a title, even when its spelling is familiar.
  final runPrefix = title.startsWith('Run ') ? 'Run ' : '';
  final literal = _hostToolFromName(title.substring(runPrefix.length));
  return (
    hostToolName: null,
    literalTitle: literal == null ? null : '$runPrefix$literal',
  );
}
