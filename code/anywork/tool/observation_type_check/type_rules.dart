/// Which resolved Dart types may be a public observation type.
///
/// The rules use only the public analyzer type/element API; no string parsing
/// and no display-string comparison.
library;

import 'package:analyzer/dart/element/element.dart';
import 'package:analyzer/dart/element/nullability_suffix.dart';
import 'package:analyzer/dart/element/type.dart';

/// Why a type was rejected; the value is the stable code used in reports.
final class TypeVerdict {
  const TypeVerdict.accepted() : reason = null, detail = null;

  const TypeVerdict.rejected(this.reason, this.detail);

  final String? reason;
  final String? detail;

  bool get isAccepted => reason == null;
}

/// Accepts non-nullable nominal class/enum types with recursively closed type
/// arguments, and rejects everything a runtime `Type` key cannot represent
/// faithfully.
///
/// `sealed` classes are abstract by definition, so "concrete nominal" cannot
/// mean "non-abstract"; abstractness is not part of this decision.
///
/// [isRoot] marks the outer public `T`. `dart:async` `FutureOr<S>` is a special
/// union type (the analyzer models it as `FutureOrTypeImpl`, which is private;
/// the public discriminator is `DartType.isDartAsyncFutureOr`), so it is not an
/// acceptable outer `T`. As a *type argument* it stays accepted: the VM reifies
/// it faithfully (`List<FutureOr<int>> != List<int>`, measured), so rejecting it
/// there would be a restriction without a runtime reason.
TypeVerdict classifyPublicType(DartType type, {bool isRoot = true}) {
  if (type is InvalidType) {
    return const TypeVerdict.rejected(
      'invalidType',
      'unresolved type annotation',
    );
  }
  if (type is DynamicType) {
    return const TypeVerdict.rejected(
      'dynamicType',
      'dynamic has no nominal identity',
    );
  }
  if (type is VoidType) {
    return const TypeVerdict.rejected(
      'voidType',
      'void is not a public value type',
    );
  }
  if (type is NeverType) {
    return const TypeVerdict.rejected(
      'neverType',
      'Never is not a public value type',
    );
  }
  if (type is FunctionType) {
    return const TypeVerdict.rejected(
      'functionType',
      'function types are not observation DTOs',
    );
  }
  if (type is RecordType) {
    return const TypeVerdict.rejected(
      'recordType',
      'record types are not observation DTOs',
    );
  }
  if (type is TypeParameterType) {
    return const TypeVerdict.rejected(
      'openTypeParameter',
      'open type parameters are not a closed concrete type',
    );
  }
  if (type.nullabilitySuffix != NullabilitySuffix.none) {
    return TypeVerdict.rejected(
      'nullableType',
      'nullability ${type.nullabilitySuffix.name} is not allowed for a public observation type',
    );
  }
  if (isRoot && type.isDartAsyncFutureOr) {
    return const TypeVerdict.rejected(
      'unionType',
      'dart:async FutureOr is a special union type, not a nominal class or enum',
    );
  }
  if (type is! InterfaceType) {
    return TypeVerdict.rejected('nonNominalType', type.runtimeType.toString());
  }
  final element = type.element.baseElement;
  if (element.kind == ElementKind.EXTENSION_TYPE) {
    return TypeVerdict.rejected(
      'extensionTypeErasure',
      'extension types erase to their representation type at runtime',
    );
  }
  if (element.kind != ElementKind.CLASS && element.kind != ElementKind.ENUM) {
    return TypeVerdict.rejected(
      'unsupportedElementKind',
      '${element.kind.name} is not a class or enum',
    );
  }
  if (type.isDartCoreObject) {
    return const TypeVerdict.rejected(
      'objectType',
      'Object is not a specific DTO type',
    );
  }
  if (type.isDartCoreNull) {
    return const TypeVerdict.rejected(
      'nullType',
      'Null is not a public DTO type',
    );
  }
  for (final argument in type.typeArguments) {
    final verdict = classifyPublicType(argument, isRoot: false);
    if (!verdict.isAccepted) {
      return verdict;
    }
  }
  return const TypeVerdict.accepted();
}
