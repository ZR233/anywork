part of 'agent_statistics_models.dart';

/// A statistics payload that does not satisfy the wire contract.
///
/// [path] names the offending field with dot segments and list indices, for
/// example `totals.measured.inputTokens.known`. Errors carry only paths and
/// type names, never field values.
final class StatisticsFormatException implements FormatException {
  const StatisticsFormatException(
    this.message, {
    required this.path,
    this.source,
  });

  @override
  final String message;

  /// Location of the offending field inside the decoded payload.
  final String path;

  @override
  final Object? source;

  @override
  int? get offset => null;

  @override
  String toString() => 'StatisticsFormatException: $message (at $path)';
}

/// Strict cursor over one decoded JSON object.
///
/// Every accessor consumes its key and [finish] rejects the keys that were
/// never read, so an unknown or mis-cased field fails loudly instead of
/// silently turning a reported value into "unknown". Optional accessors accept
/// an absent key and an explicit `null` alike, which is how the Rust contract
/// serializes `Option::None`. Integer fields reject floating-point encodings
/// such as `1.0`, exactly like serde does for `u32`/`u64`/`i64`. Nested
/// readers inherit their parent's [path], so an error always names the whole
/// location inside the payload.
final class _JsonReader {
  _JsonReader(Object? json) : this.at(json, '');

  _JsonReader.at(Object? json, this.path) : _object = _expectObject(json, path);

  static const int _uint32Max = 0xFFFFFFFF;

  final Map<String, Object?> _object;

  /// Dot-separated location of this object inside the payload; empty at the root.
  final String path;

  final Set<String> _consumed = {};

  String at(String key) => path.isEmpty ? key : '$path.$key';

  StatisticsFormatException _error(String location, String reason) =>
      StatisticsFormatException(reason, path: location);

  T _require<T>(String key, T Function(Object? value) parse) {
    _consumed.add(key);
    if (!_object.containsKey(key)) {
      throw _error(at(key), 'is required but missing');
    }
    return parse(_object[key]);
  }

  T? _optional<T>(String key, T Function(Object? value) parse) {
    _consumed.add(key);
    final value = _object[key];
    return value == null ? null : parse(value);
  }

  T _nested<T>(Object? value, String location, T Function(_JsonReader) parse) {
    final reader = _JsonReader.at(_expectObject(value, location), location);
    final parsed = parse(reader);
    reader.finish();
    return parsed;
  }

  static Map<String, Object?> _expectObject(Object? json, String location) {
    if (json is Map<String, Object?>) return json;
    throw StatisticsFormatException(
      'must be a JSON object, not ${_typeName(json)}',
      path: location.isEmpty ? '<root>' : location,
    );
  }

  static String _typeName(Object? value) =>
      value == null ? 'null' : value.runtimeType.toString();

  static String _text(Object? value, String location) {
    if (value is String) return value;
    throw StatisticsFormatException(
      'must be a string, not ${_typeName(value)}',
      path: location,
    );
  }

  static int _integer(Object? value, String location) {
    if (value is int) return value;
    throw StatisticsFormatException(
      'must be an integer, not ${_typeName(value)}',
      path: location,
    );
  }

  static int _unsigned(Object? value, String location) {
    final integer = _integer(value, location);
    if (integer >= 0) return integer;
    throw StatisticsFormatException('must not be negative', path: location);
  }

  static int _unsigned32(Object? value, String location) {
    final integer = _unsigned(value, location);
    if (integer <= _uint32Max) return integer;
    throw StatisticsFormatException('must not exceed 32 bits', path: location);
  }

  static double _real(Object? value, String location) {
    if (value is num && value.isFinite) return value.toDouble();
    throw StatisticsFormatException(
      'must be a finite number, not ${_typeName(value)}',
      path: location,
    );
  }

  static bool _boolean(Object? value, String location) {
    if (value is bool) return value;
    throw StatisticsFormatException(
      'must be a boolean, not ${_typeName(value)}',
      path: location,
    );
  }

  static E _enumeration<E extends Enum>(
    Object? value,
    String location,
    List<E> values,
  ) {
    if (value is String) {
      for (final candidate in values) {
        if (candidate.name == value) return candidate;
      }
    }
    final labels = values.map((candidate) => candidate.name).join(', ');
    throw StatisticsFormatException(
      'must be one of [$labels], not ${_typeName(value)}',
      path: location,
    );
  }

  /// A required non-blank string.
  String nonBlankString(String key) {
    final location = at(key);
    final value = _require(key, (value) => _text(value, location));
    if (value.trim().isEmpty) throw _error(location, 'must not be blank');
    return value;
  }

  /// An optional string; blank is rejected because "unknown" is `null`, never whitespace.
  String? optionalNonBlankString(String key) {
    final location = at(key);
    final value = _optional(key, (value) => _text(value, location));
    if (value != null && value.trim().isEmpty) {
      throw _error(location, 'must not be blank when present');
    }
    return value;
  }

  /// A required signed 64-bit integer.
  int integer(String key) => _require(key, (value) => _integer(value, at(key)));

  int? optionalInteger(String key) =>
      _optional(key, (value) => _integer(value, at(key)));

  static final _u64Max = (BigInt.one << 64) - BigInt.one;
  static final _decimal = RegExp(r'^(0|[1-9][0-9]*)$');

  static BigInt _unsignedDecimal(Object? value, String location) {
    if (value is String && value.length <= 20 && _decimal.hasMatch(value)) {
      final number = BigInt.parse(value);
      if (number <= _u64Max) return number;
    }
    throw StatisticsFormatException(
      'must be an unsigned 64-bit decimal string',
      path: location,
    );
  }

  BigInt unsignedDecimal(String key) =>
      _require(key, (value) => _unsignedDecimal(value, at(key)));

  BigInt? optionalUnsignedDecimal(String key) =>
      _optional(key, (value) => _unsignedDecimal(value, at(key)));

  /// A required unsigned 64-bit integer.
  int unsigned(String key) =>
      _require(key, (value) => _unsigned(value, at(key)));

  /// An optional unsigned 64-bit integer; `null` stays distinguishable from `0`.
  int? optionalUnsigned(String key) =>
      _optional(key, (value) => _unsigned(value, at(key)));

  /// A required unsigned 32-bit integer.
  int unsigned32(String key) =>
      _require(key, (value) => _unsigned32(value, at(key)));

  /// A required finite floating-point number; JSON integers are accepted.
  double real(String key) => _require(key, (value) => _real(value, at(key)));

  /// An optional finite floating-point number.
  double? optionalReal(String key) =>
      _optional(key, (value) => _real(value, at(key)));

  // Matches canonical normalized Decimal text, without binary conversion.
  static final _moneyPattern = RegExp(r'^(0|[1-9][0-9]*)([.][0-9]*[1-9])?$');

  String _money(Object? value, String location) {
    if (value is String && _moneyPattern.stringMatch(value) == value) {
      return value;
    }
    throw _error(location, 'must be a canonical non-negative decimal string');
  }

  String moneyDecimal(String key) =>
      _require(key, (value) => _money(value, at(key)));

  String? optionalMoneyDecimal(String key) =>
      _optional(key, (value) => _money(value, at(key)));

  String signedDecimal(String key) => _require(key, (value) {
    if (value is String && value.startsWith('-') && value != '-0') {
      _money(value.substring(1), at(key));
      return value;
    }
    return _money(value, at(key));
  });

  String? optionalSignedDecimal(String key) {
    if (_object[key] != null) return signedDecimal(key);
    _consumed.add(key);
    return null;
  }

  List<T> array<T>(String key, T Function(Object?, String) parse) {
    final location = at(key);
    return _require(key, (value) {
      if (value is! List) throw _error(location, 'must be a JSON array');
      return List.unmodifiable([
        for (var i = 0; i < value.length; i++) parse(value[i], '$location[$i]'),
      ]);
    });
  }

  List<T>? optionalArray<T>(String key, T Function(Object?, String) parse) {
    final location = at(key);
    return _optional(key, (value) {
      if (value is! List) throw _error(location, 'must be a JSON array');
      return List.unmodifiable([
        for (var i = 0; i < value.length; i++) parse(value[i], '$location[$i]'),
      ]);
    });
  }

  /// A required boolean.
  bool boolean(String key) =>
      _require(key, (value) => _boolean(value, at(key)));

  /// An optional boolean; absent and null both yield null.
  bool? optionalBoolean(String key) =>
      _optional(key, (value) => _boolean(value, at(key)));

  /// A required enum label; unknown labels are rejected.
  E enumeration<E extends Enum>(String key, List<E> values) =>
      _require(key, (value) => _enumeration(value, at(key), values));

  /// An optional enum label; absent and `null` both yield `null`.
  E? optionalEnumeration<E extends Enum>(String key, List<E> values) =>
      _optional(key, (value) => _enumeration(value, at(key), values));

  /// A required nested object, decoded by [parse].
  T object<T>(String key, T Function(_JsonReader reader) parse) {
    final location = at(key);
    return _require(key, (value) => _nested(value, location, parse));
  }

  /// An optional nested object; absent and `null` both yield `null`.
  T? optionalObject<T>(String key, T Function(_JsonReader reader) parse) {
    final location = at(key);
    return _optional(key, (value) => _nested(value, location, parse));
  }

  /// A required array of objects in wire order.
  List<T> objectList<T>(String key, T Function(_JsonReader reader) parse) {
    final location = at(key);
    final items = _require(key, (value) {
      if (value is List) return value;
      throw _error(location, 'must be a JSON array, not ${_typeName(value)}');
    });
    return List.unmodifiable([
      for (var index = 0; index < items.length; index++)
        _nested(items[index], '$location[$index]', parse),
    ]);
  }

  /// An optional array of objects; absent and `null` both yield an empty list.
  List<T> optionalObjectList<T>(
    String key,
    T Function(_JsonReader reader) parse,
  ) {
    final location = at(key);
    final items = _optional(key, (value) {
      if (value is List) return value;
      throw _error(location, 'must be a JSON array, not ${_typeName(value)}');
    });
    if (items == null) return const [];
    return List.unmodifiable([
      for (var index = 0; index < items.length; index++)
        _nested(items[index], '$location[$index]', parse),
    ]);
  }

  /// Rejects every key that no accessor read.
  void finish() {
    final unknown = _object.keys
        .where((key) => !_consumed.contains(key))
        .toList();
    if (unknown.isEmpty) return;
    final labels = unknown.map((key) => '"$key"').join(', ');
    // One stray key points at itself; several point at their object.
    final location = unknown.length == 1 ? at(unknown.single) : path;
    throw StatisticsFormatException(
      'has unknown field(s) $labels; the contract rejects undeclared fields',
      path: location.isEmpty ? '<root>' : location,
    );
  }
}
