/// An account key identifies the row, but is never a substitute for its name.
/// An explicit current name may legitimately match a short, user-chosen key.
String? accountDisplayLabel({
  required String accountId,
  String? currentName,
  String? historicalName,
}) {
  final current = currentName?.trim();
  if (current != null && current.isNotEmpty) return current;
  final historical = historicalName?.trim();
  if (historical == null || historical.isEmpty || historical == accountId) {
    return null;
  }
  return historical;
}
