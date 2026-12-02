// Shared with the exact argument multiset comparator. Only object key order is
// canonicalized; field presence, value types, array order and multiplicity stay.
dynamic agyCanonicalJson(dynamic value) {
  if (value is Map<String, dynamic>) {
    final keys = value.keys.toList()..sort();
    return {for (final key in keys) key: agyCanonicalJson(value[key])};
  }
  if (value is List) return value.map(agyCanonicalJson).toList();
  return value;
}
