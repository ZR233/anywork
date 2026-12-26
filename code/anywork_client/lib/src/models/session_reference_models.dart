/// An explicit reference to a Native root session. Display text grants no access.
final class SessionReference {
  const SessionReference({
    required this.threadId,
    required this.title,
    required this.workspaceId,
  });

  final String threadId;
  final String title;
  final String workspaceId;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SessionReference &&
          threadId == other.threadId &&
          title == other.title &&
          workspaceId == other.workspaceId;

  @override
  int get hashCode => Object.hash(threadId, title, workspaceId);
}

/// Preserve the selected order, without authorizing duplicate sources.
List<SessionReference> normalizeSessionReferences(
  Iterable<SessionReference> references,
) {
  final ids = <String>{};
  final result = [
    for (final reference in references)
      if (ids.add(reference.threadId)) reference,
  ];
  if (result.length > 16) {
    throw ArgumentError('A prompt may reference at most 16 sessions');
  }
  return List.unmodifiable(result);
}
