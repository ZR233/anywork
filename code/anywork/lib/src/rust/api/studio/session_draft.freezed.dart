// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'session_draft.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeAcpConfigCacheState {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpConfigCacheState);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAcpConfigCacheState()';
}


}

/// @nodoc
class $BridgeAcpConfigCacheStateCopyWith<$Res>  {
$BridgeAcpConfigCacheStateCopyWith(BridgeAcpConfigCacheState _, $Res Function(BridgeAcpConfigCacheState) __);
}


/// Adds pattern-matching-related methods to [BridgeAcpConfigCacheState].
extension BridgeAcpConfigCacheStatePatterns on BridgeAcpConfigCacheState {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeAcpConfigCacheState_Loading value)?  loading,TResult Function( BridgeAcpConfigCacheState_Ready value)?  ready,TResult Function( BridgeAcpConfigCacheState_Stale value)?  stale,TResult Function( BridgeAcpConfigCacheState_Failed value)?  failed,TResult Function( BridgeAcpConfigCacheState_AuthenticationRequired value)?  authenticationRequired,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeAcpConfigCacheState_Loading() when loading != null:
return loading(_that);case BridgeAcpConfigCacheState_Ready() when ready != null:
return ready(_that);case BridgeAcpConfigCacheState_Stale() when stale != null:
return stale(_that);case BridgeAcpConfigCacheState_Failed() when failed != null:
return failed(_that);case BridgeAcpConfigCacheState_AuthenticationRequired() when authenticationRequired != null:
return authenticationRequired(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeAcpConfigCacheState_Loading value)  loading,required TResult Function( BridgeAcpConfigCacheState_Ready value)  ready,required TResult Function( BridgeAcpConfigCacheState_Stale value)  stale,required TResult Function( BridgeAcpConfigCacheState_Failed value)  failed,required TResult Function( BridgeAcpConfigCacheState_AuthenticationRequired value)  authenticationRequired,}){
final _that = this;
switch (_that) {
case BridgeAcpConfigCacheState_Loading():
return loading(_that);case BridgeAcpConfigCacheState_Ready():
return ready(_that);case BridgeAcpConfigCacheState_Stale():
return stale(_that);case BridgeAcpConfigCacheState_Failed():
return failed(_that);case BridgeAcpConfigCacheState_AuthenticationRequired():
return authenticationRequired(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeAcpConfigCacheState_Loading value)?  loading,TResult? Function( BridgeAcpConfigCacheState_Ready value)?  ready,TResult? Function( BridgeAcpConfigCacheState_Stale value)?  stale,TResult? Function( BridgeAcpConfigCacheState_Failed value)?  failed,TResult? Function( BridgeAcpConfigCacheState_AuthenticationRequired value)?  authenticationRequired,}){
final _that = this;
switch (_that) {
case BridgeAcpConfigCacheState_Loading() when loading != null:
return loading(_that);case BridgeAcpConfigCacheState_Ready() when ready != null:
return ready(_that);case BridgeAcpConfigCacheState_Stale() when stale != null:
return stale(_that);case BridgeAcpConfigCacheState_Failed() when failed != null:
return failed(_that);case BridgeAcpConfigCacheState_AuthenticationRequired() when authenticationRequired != null:
return authenticationRequired(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  loading,TResult Function( BridgeAcpDraftConfiguration snapshot)?  ready,TResult Function( BridgeAcpDraftConfiguration snapshot,  bool refreshing,  BridgeAcpAuthFailure? failure)?  stale,TResult Function( BridgeAcpAuthFailure failure)?  failed,TResult Function()?  authenticationRequired,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeAcpConfigCacheState_Loading() when loading != null:
return loading();case BridgeAcpConfigCacheState_Ready() when ready != null:
return ready(_that.snapshot);case BridgeAcpConfigCacheState_Stale() when stale != null:
return stale(_that.snapshot,_that.refreshing,_that.failure);case BridgeAcpConfigCacheState_Failed() when failed != null:
return failed(_that.failure);case BridgeAcpConfigCacheState_AuthenticationRequired() when authenticationRequired != null:
return authenticationRequired();case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  loading,required TResult Function( BridgeAcpDraftConfiguration snapshot)  ready,required TResult Function( BridgeAcpDraftConfiguration snapshot,  bool refreshing,  BridgeAcpAuthFailure? failure)  stale,required TResult Function( BridgeAcpAuthFailure failure)  failed,required TResult Function()  authenticationRequired,}) {final _that = this;
switch (_that) {
case BridgeAcpConfigCacheState_Loading():
return loading();case BridgeAcpConfigCacheState_Ready():
return ready(_that.snapshot);case BridgeAcpConfigCacheState_Stale():
return stale(_that.snapshot,_that.refreshing,_that.failure);case BridgeAcpConfigCacheState_Failed():
return failed(_that.failure);case BridgeAcpConfigCacheState_AuthenticationRequired():
return authenticationRequired();}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  loading,TResult? Function( BridgeAcpDraftConfiguration snapshot)?  ready,TResult? Function( BridgeAcpDraftConfiguration snapshot,  bool refreshing,  BridgeAcpAuthFailure? failure)?  stale,TResult? Function( BridgeAcpAuthFailure failure)?  failed,TResult? Function()?  authenticationRequired,}) {final _that = this;
switch (_that) {
case BridgeAcpConfigCacheState_Loading() when loading != null:
return loading();case BridgeAcpConfigCacheState_Ready() when ready != null:
return ready(_that.snapshot);case BridgeAcpConfigCacheState_Stale() when stale != null:
return stale(_that.snapshot,_that.refreshing,_that.failure);case BridgeAcpConfigCacheState_Failed() when failed != null:
return failed(_that.failure);case BridgeAcpConfigCacheState_AuthenticationRequired() when authenticationRequired != null:
return authenticationRequired();case _:
  return null;

}
}

}

/// @nodoc


class BridgeAcpConfigCacheState_Loading extends BridgeAcpConfigCacheState {
  const BridgeAcpConfigCacheState_Loading(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpConfigCacheState_Loading);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAcpConfigCacheState.loading()';
}


}




/// @nodoc


class BridgeAcpConfigCacheState_Ready extends BridgeAcpConfigCacheState {
  const BridgeAcpConfigCacheState_Ready({required this.snapshot}): super._();


 final  BridgeAcpDraftConfiguration snapshot;

/// Create a copy of BridgeAcpConfigCacheState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAcpConfigCacheState_ReadyCopyWith<BridgeAcpConfigCacheState_Ready> get copyWith => _$BridgeAcpConfigCacheState_ReadyCopyWithImpl<BridgeAcpConfigCacheState_Ready>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpConfigCacheState_Ready&&(identical(other.snapshot, snapshot) || other.snapshot == snapshot));
}


@override
int get hashCode {
    return Object.hash(runtimeType,snapshot);
}

@override
String toString() {
    return 'BridgeAcpConfigCacheState.ready(snapshot: $snapshot)';
}


}

/// @nodoc
abstract mixin class $BridgeAcpConfigCacheState_ReadyCopyWith<$Res> implements $BridgeAcpConfigCacheStateCopyWith<$Res> {
  factory $BridgeAcpConfigCacheState_ReadyCopyWith(BridgeAcpConfigCacheState_Ready value, $Res Function(BridgeAcpConfigCacheState_Ready) _then) = _$BridgeAcpConfigCacheState_ReadyCopyWithImpl;
@useResult
$Res call({
 BridgeAcpDraftConfiguration snapshot
});




}
/// @nodoc
class _$BridgeAcpConfigCacheState_ReadyCopyWithImpl<$Res>
    implements $BridgeAcpConfigCacheState_ReadyCopyWith<$Res> {
  _$BridgeAcpConfigCacheState_ReadyCopyWithImpl(this._self, this._then);

  final BridgeAcpConfigCacheState_Ready _self;
  final $Res Function(BridgeAcpConfigCacheState_Ready) _then;

/// Create a copy of BridgeAcpConfigCacheState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? snapshot = null,}) {
  return _then(BridgeAcpConfigCacheState_Ready(
snapshot: null == snapshot ? _self.snapshot : snapshot // ignore: cast_nullable_to_non_nullable
as BridgeAcpDraftConfiguration,
  ));
}


}

/// @nodoc


class BridgeAcpConfigCacheState_Stale extends BridgeAcpConfigCacheState {
  const BridgeAcpConfigCacheState_Stale({required this.snapshot, required this.refreshing, this.failure}): super._();


 final  BridgeAcpDraftConfiguration snapshot;
 final  bool refreshing;
 final  BridgeAcpAuthFailure? failure;

/// Create a copy of BridgeAcpConfigCacheState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAcpConfigCacheState_StaleCopyWith<BridgeAcpConfigCacheState_Stale> get copyWith => _$BridgeAcpConfigCacheState_StaleCopyWithImpl<BridgeAcpConfigCacheState_Stale>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpConfigCacheState_Stale&&(identical(other.snapshot, snapshot) || other.snapshot == snapshot)&&(identical(other.refreshing, refreshing) || other.refreshing == refreshing)&&(identical(other.failure, failure) || other.failure == failure));
}


@override
int get hashCode {
    return Object.hash(runtimeType,snapshot,refreshing,failure);
}

@override
String toString() {
    return 'BridgeAcpConfigCacheState.stale(snapshot: $snapshot, refreshing: $refreshing, failure: $failure)';
}


}

/// @nodoc
abstract mixin class $BridgeAcpConfigCacheState_StaleCopyWith<$Res> implements $BridgeAcpConfigCacheStateCopyWith<$Res> {
  factory $BridgeAcpConfigCacheState_StaleCopyWith(BridgeAcpConfigCacheState_Stale value, $Res Function(BridgeAcpConfigCacheState_Stale) _then) = _$BridgeAcpConfigCacheState_StaleCopyWithImpl;
@useResult
$Res call({
 BridgeAcpDraftConfiguration snapshot, bool refreshing, BridgeAcpAuthFailure? failure
});




}
/// @nodoc
class _$BridgeAcpConfigCacheState_StaleCopyWithImpl<$Res>
    implements $BridgeAcpConfigCacheState_StaleCopyWith<$Res> {
  _$BridgeAcpConfigCacheState_StaleCopyWithImpl(this._self, this._then);

  final BridgeAcpConfigCacheState_Stale _self;
  final $Res Function(BridgeAcpConfigCacheState_Stale) _then;

/// Create a copy of BridgeAcpConfigCacheState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? snapshot = null,Object? refreshing = null,Object? failure = freezed,}) {
  return _then(BridgeAcpConfigCacheState_Stale(
snapshot: null == snapshot ? _self.snapshot : snapshot // ignore: cast_nullable_to_non_nullable
as BridgeAcpDraftConfiguration,refreshing: null == refreshing ? _self.refreshing : refreshing // ignore: cast_nullable_to_non_nullable
as bool,failure: freezed == failure ? _self.failure : failure // ignore: cast_nullable_to_non_nullable
as BridgeAcpAuthFailure?,
  ));
}


}

/// @nodoc


class BridgeAcpConfigCacheState_Failed extends BridgeAcpConfigCacheState {
  const BridgeAcpConfigCacheState_Failed({required this.failure}): super._();


 final  BridgeAcpAuthFailure failure;

/// Create a copy of BridgeAcpConfigCacheState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAcpConfigCacheState_FailedCopyWith<BridgeAcpConfigCacheState_Failed> get copyWith => _$BridgeAcpConfigCacheState_FailedCopyWithImpl<BridgeAcpConfigCacheState_Failed>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpConfigCacheState_Failed&&(identical(other.failure, failure) || other.failure == failure));
}


@override
int get hashCode {
    return Object.hash(runtimeType,failure);
}

@override
String toString() {
    return 'BridgeAcpConfigCacheState.failed(failure: $failure)';
}


}

/// @nodoc
abstract mixin class $BridgeAcpConfigCacheState_FailedCopyWith<$Res> implements $BridgeAcpConfigCacheStateCopyWith<$Res> {
  factory $BridgeAcpConfigCacheState_FailedCopyWith(BridgeAcpConfigCacheState_Failed value, $Res Function(BridgeAcpConfigCacheState_Failed) _then) = _$BridgeAcpConfigCacheState_FailedCopyWithImpl;
@useResult
$Res call({
 BridgeAcpAuthFailure failure
});




}
/// @nodoc
class _$BridgeAcpConfigCacheState_FailedCopyWithImpl<$Res>
    implements $BridgeAcpConfigCacheState_FailedCopyWith<$Res> {
  _$BridgeAcpConfigCacheState_FailedCopyWithImpl(this._self, this._then);

  final BridgeAcpConfigCacheState_Failed _self;
  final $Res Function(BridgeAcpConfigCacheState_Failed) _then;

/// Create a copy of BridgeAcpConfigCacheState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? failure = null,}) {
  return _then(BridgeAcpConfigCacheState_Failed(
failure: null == failure ? _self.failure : failure // ignore: cast_nullable_to_non_nullable
as BridgeAcpAuthFailure,
  ));
}


}

/// @nodoc


class BridgeAcpConfigCacheState_AuthenticationRequired extends BridgeAcpConfigCacheState {
  const BridgeAcpConfigCacheState_AuthenticationRequired(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpConfigCacheState_AuthenticationRequired);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAcpConfigCacheState.authenticationRequired()';
}


}




/// @nodoc
mixin _$BridgeDraftBackend {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftBackend);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeDraftBackend()';
}


}

/// @nodoc
class $BridgeDraftBackendCopyWith<$Res>  {
$BridgeDraftBackendCopyWith(BridgeDraftBackend _, $Res Function(BridgeDraftBackend) __);
}


/// Adds pattern-matching-related methods to [BridgeDraftBackend].
extension BridgeDraftBackendPatterns on BridgeDraftBackend {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeDraftBackend_Native value)?  native,TResult Function( BridgeDraftBackend_Acp value)?  acp,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeDraftBackend_Native() when native != null:
return native(_that);case BridgeDraftBackend_Acp() when acp != null:
return acp(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeDraftBackend_Native value)  native,required TResult Function( BridgeDraftBackend_Acp value)  acp,}){
final _that = this;
switch (_that) {
case BridgeDraftBackend_Native():
return native(_that);case BridgeDraftBackend_Acp():
return acp(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeDraftBackend_Native value)?  native,TResult? Function( BridgeDraftBackend_Acp value)?  acp,}){
final _that = this;
switch (_that) {
case BridgeDraftBackend_Native() when native != null:
return native(_that);case BridgeDraftBackend_Acp() when acp != null:
return acp(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeNewThreadModelRoute? route,  String? serviceTier)?  native,TResult Function( String accountId,  BigInt expectedConnectionRevision,  List<BridgeDraftAcpSelection> selections,  BridgeAcpModeId? legacyMode)?  acp,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeDraftBackend_Native() when native != null:
return native(_that.route,_that.serviceTier);case BridgeDraftBackend_Acp() when acp != null:
return acp(_that.accountId,_that.expectedConnectionRevision,_that.selections,_that.legacyMode);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeNewThreadModelRoute? route,  String? serviceTier)  native,required TResult Function( String accountId,  BigInt expectedConnectionRevision,  List<BridgeDraftAcpSelection> selections,  BridgeAcpModeId? legacyMode)  acp,}) {final _that = this;
switch (_that) {
case BridgeDraftBackend_Native():
return native(_that.route,_that.serviceTier);case BridgeDraftBackend_Acp():
return acp(_that.accountId,_that.expectedConnectionRevision,_that.selections,_that.legacyMode);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeNewThreadModelRoute? route,  String? serviceTier)?  native,TResult? Function( String accountId,  BigInt expectedConnectionRevision,  List<BridgeDraftAcpSelection> selections,  BridgeAcpModeId? legacyMode)?  acp,}) {final _that = this;
switch (_that) {
case BridgeDraftBackend_Native() when native != null:
return native(_that.route,_that.serviceTier);case BridgeDraftBackend_Acp() when acp != null:
return acp(_that.accountId,_that.expectedConnectionRevision,_that.selections,_that.legacyMode);case _:
  return null;

}
}

}

/// @nodoc


class BridgeDraftBackend_Native extends BridgeDraftBackend {
  const BridgeDraftBackend_Native({this.route, this.serviceTier}): super._();


 final  BridgeNewThreadModelRoute? route;
 final  String? serviceTier;

/// Create a copy of BridgeDraftBackend
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftBackend_NativeCopyWith<BridgeDraftBackend_Native> get copyWith => _$BridgeDraftBackend_NativeCopyWithImpl<BridgeDraftBackend_Native>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftBackend_Native&&(identical(other.route, route) || other.route == route)&&(identical(other.serviceTier, serviceTier) || other.serviceTier == serviceTier));
}


@override
int get hashCode {
    return Object.hash(runtimeType,route,serviceTier);
}

@override
String toString() {
    return 'BridgeDraftBackend.native(route: $route, serviceTier: $serviceTier)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftBackend_NativeCopyWith<$Res> implements $BridgeDraftBackendCopyWith<$Res> {
  factory $BridgeDraftBackend_NativeCopyWith(BridgeDraftBackend_Native value, $Res Function(BridgeDraftBackend_Native) _then) = _$BridgeDraftBackend_NativeCopyWithImpl;
@useResult
$Res call({
 BridgeNewThreadModelRoute? route, String? serviceTier
});




}
/// @nodoc
class _$BridgeDraftBackend_NativeCopyWithImpl<$Res>
    implements $BridgeDraftBackend_NativeCopyWith<$Res> {
  _$BridgeDraftBackend_NativeCopyWithImpl(this._self, this._then);

  final BridgeDraftBackend_Native _self;
  final $Res Function(BridgeDraftBackend_Native) _then;

/// Create a copy of BridgeDraftBackend
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? route = freezed,Object? serviceTier = freezed,}) {
  return _then(BridgeDraftBackend_Native(
route: freezed == route ? _self.route : route // ignore: cast_nullable_to_non_nullable
as BridgeNewThreadModelRoute?,serviceTier: freezed == serviceTier ? _self.serviceTier : serviceTier // ignore: cast_nullable_to_non_nullable
as String?,
  ));
}


}

/// @nodoc


class BridgeDraftBackend_Acp extends BridgeDraftBackend {
  const BridgeDraftBackend_Acp({required this.accountId, required this.expectedConnectionRevision, required  List<BridgeDraftAcpSelection> selections, this.legacyMode}): _selections = selections,super._();


 final  String accountId;
 final  BigInt expectedConnectionRevision;
 final  List<BridgeDraftAcpSelection> _selections;
 List<BridgeDraftAcpSelection> get selections {
  if (_selections is EqualUnmodifiableListView) return _selections;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_selections);
}

 final  BridgeAcpModeId? legacyMode;

/// Create a copy of BridgeDraftBackend
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftBackend_AcpCopyWith<BridgeDraftBackend_Acp> get copyWith => _$BridgeDraftBackend_AcpCopyWithImpl<BridgeDraftBackend_Acp>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftBackend_Acp&&(identical(other.accountId, accountId) || other.accountId == accountId)&&(identical(other.expectedConnectionRevision, expectedConnectionRevision) || other.expectedConnectionRevision == expectedConnectionRevision)&&const DeepCollectionEquality().equals(other.selections, _selections)&&(identical(other.legacyMode, legacyMode) || other.legacyMode == legacyMode));
}


@override
int get hashCode {
    return Object.hash(runtimeType,accountId,expectedConnectionRevision,const DeepCollectionEquality().hash(_selections),legacyMode);
}

@override
String toString() {
    return 'BridgeDraftBackend.acp(accountId: $accountId, expectedConnectionRevision: $expectedConnectionRevision, selections: $selections, legacyMode: $legacyMode)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftBackend_AcpCopyWith<$Res> implements $BridgeDraftBackendCopyWith<$Res> {
  factory $BridgeDraftBackend_AcpCopyWith(BridgeDraftBackend_Acp value, $Res Function(BridgeDraftBackend_Acp) _then) = _$BridgeDraftBackend_AcpCopyWithImpl;
@useResult
$Res call({
 String accountId, BigInt expectedConnectionRevision, List<BridgeDraftAcpSelection> selections, BridgeAcpModeId? legacyMode
});




}
/// @nodoc
class _$BridgeDraftBackend_AcpCopyWithImpl<$Res>
    implements $BridgeDraftBackend_AcpCopyWith<$Res> {
  _$BridgeDraftBackend_AcpCopyWithImpl(this._self, this._then);

  final BridgeDraftBackend_Acp _self;
  final $Res Function(BridgeDraftBackend_Acp) _then;

/// Create a copy of BridgeDraftBackend
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? accountId = null,Object? expectedConnectionRevision = null,Object? selections = null,Object? legacyMode = freezed,}) {
  return _then(BridgeDraftBackend_Acp(
accountId: null == accountId ? _self.accountId : accountId // ignore: cast_nullable_to_non_nullable
as String,expectedConnectionRevision: null == expectedConnectionRevision ? _self.expectedConnectionRevision : expectedConnectionRevision // ignore: cast_nullable_to_non_nullable
as BigInt,selections: null == selections ? _self._selections : selections // ignore: cast_nullable_to_non_nullable
as List<BridgeDraftAcpSelection>,legacyMode: freezed == legacyMode ? _self.legacyMode : legacyMode // ignore: cast_nullable_to_non_nullable
as BridgeAcpModeId?,
  ));
}


}

/// @nodoc
mixin _$BridgeDraftStartEvent {

 Object get field0;



@override
bool operator ==(Object other) {
  final _this = this as BridgeDraftStartEvent;
  return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartEvent&&const DeepCollectionEquality().equals(other.field0, _this.field0));
}


@override
int get hashCode {
  final _this = this as BridgeDraftStartEvent;
  return Object.hash(runtimeType,const DeepCollectionEquality().hash(_this.field0));
}

@override
String toString() {
  final _this = this as BridgeDraftStartEvent;
  return 'BridgeDraftStartEvent(field0: ${_this.field0})';
}


}

/// @nodoc
class $BridgeDraftStartEventCopyWith<$Res>  {
$BridgeDraftStartEventCopyWith(BridgeDraftStartEvent _, $Res Function(BridgeDraftStartEvent) __);
}


/// Adds pattern-matching-related methods to [BridgeDraftStartEvent].
extension BridgeDraftStartEventPatterns on BridgeDraftStartEvent {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeDraftStartEvent_Progress value)?  progress,TResult Function( BridgeDraftStartEvent_State value)?  state,TResult Function( BridgeDraftStartEvent_Failed value)?  failed,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeDraftStartEvent_Progress() when progress != null:
return progress(_that);case BridgeDraftStartEvent_State() when state != null:
return state(_that);case BridgeDraftStartEvent_Failed() when failed != null:
return failed(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeDraftStartEvent_Progress value)  progress,required TResult Function( BridgeDraftStartEvent_State value)  state,required TResult Function( BridgeDraftStartEvent_Failed value)  failed,}){
final _that = this;
switch (_that) {
case BridgeDraftStartEvent_Progress():
return progress(_that);case BridgeDraftStartEvent_State():
return state(_that);case BridgeDraftStartEvent_Failed():
return failed(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeDraftStartEvent_Progress value)?  progress,TResult? Function( BridgeDraftStartEvent_State value)?  state,TResult? Function( BridgeDraftStartEvent_Failed value)?  failed,}){
final _that = this;
switch (_that) {
case BridgeDraftStartEvent_Progress() when progress != null:
return progress(_that);case BridgeDraftStartEvent_State() when state != null:
return state(_that);case BridgeDraftStartEvent_Failed() when failed != null:
return failed(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeThreadPreparationProgress field0)?  progress,TResult Function( BridgeDraftStartState field0)?  state,TResult Function( BridgeAcpBusinessError field0)?  failed,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeDraftStartEvent_Progress() when progress != null:
return progress(_that.field0);case BridgeDraftStartEvent_State() when state != null:
return state(_that.field0);case BridgeDraftStartEvent_Failed() when failed != null:
return failed(_that.field0);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeThreadPreparationProgress field0)  progress,required TResult Function( BridgeDraftStartState field0)  state,required TResult Function( BridgeAcpBusinessError field0)  failed,}) {final _that = this;
switch (_that) {
case BridgeDraftStartEvent_Progress():
return progress(_that.field0);case BridgeDraftStartEvent_State():
return state(_that.field0);case BridgeDraftStartEvent_Failed():
return failed(_that.field0);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeThreadPreparationProgress field0)?  progress,TResult? Function( BridgeDraftStartState field0)?  state,TResult? Function( BridgeAcpBusinessError field0)?  failed,}) {final _that = this;
switch (_that) {
case BridgeDraftStartEvent_Progress() when progress != null:
return progress(_that.field0);case BridgeDraftStartEvent_State() when state != null:
return state(_that.field0);case BridgeDraftStartEvent_Failed() when failed != null:
return failed(_that.field0);case _:
  return null;

}
}

}

/// @nodoc


class BridgeDraftStartEvent_Progress extends BridgeDraftStartEvent {
  const BridgeDraftStartEvent_Progress(this.field0): super._();


@override final  BridgeThreadPreparationProgress field0;

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartEvent_ProgressCopyWith<BridgeDraftStartEvent_Progress> get copyWith => _$BridgeDraftStartEvent_ProgressCopyWithImpl<BridgeDraftStartEvent_Progress>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartEvent_Progress&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeDraftStartEvent.progress(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartEvent_ProgressCopyWith<$Res> implements $BridgeDraftStartEventCopyWith<$Res> {
  factory $BridgeDraftStartEvent_ProgressCopyWith(BridgeDraftStartEvent_Progress value, $Res Function(BridgeDraftStartEvent_Progress) _then) = _$BridgeDraftStartEvent_ProgressCopyWithImpl;
@useResult
$Res call({
 BridgeThreadPreparationProgress field0
});




}
/// @nodoc
class _$BridgeDraftStartEvent_ProgressCopyWithImpl<$Res>
    implements $BridgeDraftStartEvent_ProgressCopyWith<$Res> {
  _$BridgeDraftStartEvent_ProgressCopyWithImpl(this._self, this._then);

  final BridgeDraftStartEvent_Progress _self;
  final $Res Function(BridgeDraftStartEvent_Progress) _then;

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeDraftStartEvent_Progress(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeThreadPreparationProgress,
  ));
}


}

/// @nodoc


class BridgeDraftStartEvent_State extends BridgeDraftStartEvent {
  const BridgeDraftStartEvent_State(this.field0): super._();


@override final  BridgeDraftStartState field0;

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartEvent_StateCopyWith<BridgeDraftStartEvent_State> get copyWith => _$BridgeDraftStartEvent_StateCopyWithImpl<BridgeDraftStartEvent_State>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartEvent_State&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeDraftStartEvent.state(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartEvent_StateCopyWith<$Res> implements $BridgeDraftStartEventCopyWith<$Res> {
  factory $BridgeDraftStartEvent_StateCopyWith(BridgeDraftStartEvent_State value, $Res Function(BridgeDraftStartEvent_State) _then) = _$BridgeDraftStartEvent_StateCopyWithImpl;
@useResult
$Res call({
 BridgeDraftStartState field0
});


$BridgeDraftStartStateCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeDraftStartEvent_StateCopyWithImpl<$Res>
    implements $BridgeDraftStartEvent_StateCopyWith<$Res> {
  _$BridgeDraftStartEvent_StateCopyWithImpl(this._self, this._then);

  final BridgeDraftStartEvent_State _self;
  final $Res Function(BridgeDraftStartEvent_State) _then;

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeDraftStartEvent_State(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeDraftStartState,
  ));
}

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeDraftStartStateCopyWith<$Res> get field0 {

  return $BridgeDraftStartStateCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeDraftStartEvent_Failed extends BridgeDraftStartEvent {
  const BridgeDraftStartEvent_Failed(this.field0): super._();


@override final  BridgeAcpBusinessError field0;

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartEvent_FailedCopyWith<BridgeDraftStartEvent_Failed> get copyWith => _$BridgeDraftStartEvent_FailedCopyWithImpl<BridgeDraftStartEvent_Failed>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartEvent_Failed&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeDraftStartEvent.failed(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartEvent_FailedCopyWith<$Res> implements $BridgeDraftStartEventCopyWith<$Res> {
  factory $BridgeDraftStartEvent_FailedCopyWith(BridgeDraftStartEvent_Failed value, $Res Function(BridgeDraftStartEvent_Failed) _then) = _$BridgeDraftStartEvent_FailedCopyWithImpl;
@useResult
$Res call({
 BridgeAcpBusinessError field0
});


$BridgeAcpBusinessErrorCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeDraftStartEvent_FailedCopyWithImpl<$Res>
    implements $BridgeDraftStartEvent_FailedCopyWith<$Res> {
  _$BridgeDraftStartEvent_FailedCopyWithImpl(this._self, this._then);

  final BridgeDraftStartEvent_Failed _self;
  final $Res Function(BridgeDraftStartEvent_Failed) _then;

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeDraftStartEvent_Failed(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAcpBusinessError,
  ));
}

/// Create a copy of BridgeDraftStartEvent
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeAcpBusinessErrorCopyWith<$Res> get field0 {

  return $BridgeAcpBusinessErrorCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc
mixin _$BridgeDraftStartState {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartState);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeDraftStartState()';
}


}

/// @nodoc
class $BridgeDraftStartStateCopyWith<$Res>  {
$BridgeDraftStartStateCopyWith(BridgeDraftStartState _, $Res Function(BridgeDraftStartState) __);
}


/// Adds pattern-matching-related methods to [BridgeDraftStartState].
extension BridgeDraftStartStatePatterns on BridgeDraftStartState {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeDraftStartState_Starting value)?  starting,TResult Function( BridgeDraftStartState_BackendRejected value)?  backendRejected,TResult Function( BridgeDraftStartState_NativeSubmitted value)?  nativeSubmitted,TResult Function( BridgeDraftStartState_NativeNeedsInput value)?  nativeNeedsInput,TResult Function( BridgeDraftStartState_AcpSubmitted value)?  acpSubmitted,TResult Function( BridgeDraftStartState_AcpNeedsInput value)?  acpNeedsInput,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeDraftStartState_Starting() when starting != null:
return starting(_that);case BridgeDraftStartState_BackendRejected() when backendRejected != null:
return backendRejected(_that);case BridgeDraftStartState_NativeSubmitted() when nativeSubmitted != null:
return nativeSubmitted(_that);case BridgeDraftStartState_NativeNeedsInput() when nativeNeedsInput != null:
return nativeNeedsInput(_that);case BridgeDraftStartState_AcpSubmitted() when acpSubmitted != null:
return acpSubmitted(_that);case BridgeDraftStartState_AcpNeedsInput() when acpNeedsInput != null:
return acpNeedsInput(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeDraftStartState_Starting value)  starting,required TResult Function( BridgeDraftStartState_BackendRejected value)  backendRejected,required TResult Function( BridgeDraftStartState_NativeSubmitted value)  nativeSubmitted,required TResult Function( BridgeDraftStartState_NativeNeedsInput value)  nativeNeedsInput,required TResult Function( BridgeDraftStartState_AcpSubmitted value)  acpSubmitted,required TResult Function( BridgeDraftStartState_AcpNeedsInput value)  acpNeedsInput,}){
final _that = this;
switch (_that) {
case BridgeDraftStartState_Starting():
return starting(_that);case BridgeDraftStartState_BackendRejected():
return backendRejected(_that);case BridgeDraftStartState_NativeSubmitted():
return nativeSubmitted(_that);case BridgeDraftStartState_NativeNeedsInput():
return nativeNeedsInput(_that);case BridgeDraftStartState_AcpSubmitted():
return acpSubmitted(_that);case BridgeDraftStartState_AcpNeedsInput():
return acpNeedsInput(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeDraftStartState_Starting value)?  starting,TResult? Function( BridgeDraftStartState_BackendRejected value)?  backendRejected,TResult? Function( BridgeDraftStartState_NativeSubmitted value)?  nativeSubmitted,TResult? Function( BridgeDraftStartState_NativeNeedsInput value)?  nativeNeedsInput,TResult? Function( BridgeDraftStartState_AcpSubmitted value)?  acpSubmitted,TResult? Function( BridgeDraftStartState_AcpNeedsInput value)?  acpNeedsInput,}){
final _that = this;
switch (_that) {
case BridgeDraftStartState_Starting() when starting != null:
return starting(_that);case BridgeDraftStartState_BackendRejected() when backendRejected != null:
return backendRejected(_that);case BridgeDraftStartState_NativeSubmitted() when nativeSubmitted != null:
return nativeSubmitted(_that);case BridgeDraftStartState_NativeNeedsInput() when nativeNeedsInput != null:
return nativeNeedsInput(_that);case BridgeDraftStartState_AcpSubmitted() when acpSubmitted != null:
return acpSubmitted(_that);case BridgeDraftStartState_AcpNeedsInput() when acpNeedsInput != null:
return acpNeedsInput(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeDraftStartPhase phase)?  starting,TResult Function( BridgeAcpBusinessFailure error)?  backendRejected,TResult Function( StartNewThreadResponse response)?  nativeSubmitted,TResult Function( BridgeThread thread,  BridgeError error)?  nativeNeedsInput,TResult Function( BridgeAcpSessionTarget target,  BridgeAcpComposerReceipt receipt)?  acpSubmitted,TResult Function( String threadId,  BridgeAcpBusinessFailure error)?  acpNeedsInput,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeDraftStartState_Starting() when starting != null:
return starting(_that.phase);case BridgeDraftStartState_BackendRejected() when backendRejected != null:
return backendRejected(_that.error);case BridgeDraftStartState_NativeSubmitted() when nativeSubmitted != null:
return nativeSubmitted(_that.response);case BridgeDraftStartState_NativeNeedsInput() when nativeNeedsInput != null:
return nativeNeedsInput(_that.thread,_that.error);case BridgeDraftStartState_AcpSubmitted() when acpSubmitted != null:
return acpSubmitted(_that.target,_that.receipt);case BridgeDraftStartState_AcpNeedsInput() when acpNeedsInput != null:
return acpNeedsInput(_that.threadId,_that.error);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeDraftStartPhase phase)  starting,required TResult Function( BridgeAcpBusinessFailure error)  backendRejected,required TResult Function( StartNewThreadResponse response)  nativeSubmitted,required TResult Function( BridgeThread thread,  BridgeError error)  nativeNeedsInput,required TResult Function( BridgeAcpSessionTarget target,  BridgeAcpComposerReceipt receipt)  acpSubmitted,required TResult Function( String threadId,  BridgeAcpBusinessFailure error)  acpNeedsInput,}) {final _that = this;
switch (_that) {
case BridgeDraftStartState_Starting():
return starting(_that.phase);case BridgeDraftStartState_BackendRejected():
return backendRejected(_that.error);case BridgeDraftStartState_NativeSubmitted():
return nativeSubmitted(_that.response);case BridgeDraftStartState_NativeNeedsInput():
return nativeNeedsInput(_that.thread,_that.error);case BridgeDraftStartState_AcpSubmitted():
return acpSubmitted(_that.target,_that.receipt);case BridgeDraftStartState_AcpNeedsInput():
return acpNeedsInput(_that.threadId,_that.error);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeDraftStartPhase phase)?  starting,TResult? Function( BridgeAcpBusinessFailure error)?  backendRejected,TResult? Function( StartNewThreadResponse response)?  nativeSubmitted,TResult? Function( BridgeThread thread,  BridgeError error)?  nativeNeedsInput,TResult? Function( BridgeAcpSessionTarget target,  BridgeAcpComposerReceipt receipt)?  acpSubmitted,TResult? Function( String threadId,  BridgeAcpBusinessFailure error)?  acpNeedsInput,}) {final _that = this;
switch (_that) {
case BridgeDraftStartState_Starting() when starting != null:
return starting(_that.phase);case BridgeDraftStartState_BackendRejected() when backendRejected != null:
return backendRejected(_that.error);case BridgeDraftStartState_NativeSubmitted() when nativeSubmitted != null:
return nativeSubmitted(_that.response);case BridgeDraftStartState_NativeNeedsInput() when nativeNeedsInput != null:
return nativeNeedsInput(_that.thread,_that.error);case BridgeDraftStartState_AcpSubmitted() when acpSubmitted != null:
return acpSubmitted(_that.target,_that.receipt);case BridgeDraftStartState_AcpNeedsInput() when acpNeedsInput != null:
return acpNeedsInput(_that.threadId,_that.error);case _:
  return null;

}
}

}

/// @nodoc


class BridgeDraftStartState_Starting extends BridgeDraftStartState {
  const BridgeDraftStartState_Starting({required this.phase}): super._();


 final  BridgeDraftStartPhase phase;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartState_StartingCopyWith<BridgeDraftStartState_Starting> get copyWith => _$BridgeDraftStartState_StartingCopyWithImpl<BridgeDraftStartState_Starting>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartState_Starting&&(identical(other.phase, phase) || other.phase == phase));
}


@override
int get hashCode {
    return Object.hash(runtimeType,phase);
}

@override
String toString() {
    return 'BridgeDraftStartState.starting(phase: $phase)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartState_StartingCopyWith<$Res> implements $BridgeDraftStartStateCopyWith<$Res> {
  factory $BridgeDraftStartState_StartingCopyWith(BridgeDraftStartState_Starting value, $Res Function(BridgeDraftStartState_Starting) _then) = _$BridgeDraftStartState_StartingCopyWithImpl;
@useResult
$Res call({
 BridgeDraftStartPhase phase
});




}
/// @nodoc
class _$BridgeDraftStartState_StartingCopyWithImpl<$Res>
    implements $BridgeDraftStartState_StartingCopyWith<$Res> {
  _$BridgeDraftStartState_StartingCopyWithImpl(this._self, this._then);

  final BridgeDraftStartState_Starting _self;
  final $Res Function(BridgeDraftStartState_Starting) _then;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? phase = null,}) {
  return _then(BridgeDraftStartState_Starting(
phase: null == phase ? _self.phase : phase // ignore: cast_nullable_to_non_nullable
as BridgeDraftStartPhase,
  ));
}


}

/// @nodoc


class BridgeDraftStartState_BackendRejected extends BridgeDraftStartState {
  const BridgeDraftStartState_BackendRejected({required this.error}): super._();


 final  BridgeAcpBusinessFailure error;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartState_BackendRejectedCopyWith<BridgeDraftStartState_BackendRejected> get copyWith => _$BridgeDraftStartState_BackendRejectedCopyWithImpl<BridgeDraftStartState_BackendRejected>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartState_BackendRejected&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode {
    return Object.hash(runtimeType,error);
}

@override
String toString() {
    return 'BridgeDraftStartState.backendRejected(error: $error)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartState_BackendRejectedCopyWith<$Res> implements $BridgeDraftStartStateCopyWith<$Res> {
  factory $BridgeDraftStartState_BackendRejectedCopyWith(BridgeDraftStartState_BackendRejected value, $Res Function(BridgeDraftStartState_BackendRejected) _then) = _$BridgeDraftStartState_BackendRejectedCopyWithImpl;
@useResult
$Res call({
 BridgeAcpBusinessFailure error
});




}
/// @nodoc
class _$BridgeDraftStartState_BackendRejectedCopyWithImpl<$Res>
    implements $BridgeDraftStartState_BackendRejectedCopyWith<$Res> {
  _$BridgeDraftStartState_BackendRejectedCopyWithImpl(this._self, this._then);

  final BridgeDraftStartState_BackendRejected _self;
  final $Res Function(BridgeDraftStartState_BackendRejected) _then;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? error = null,}) {
  return _then(BridgeDraftStartState_BackendRejected(
error: null == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as BridgeAcpBusinessFailure,
  ));
}


}

/// @nodoc


class BridgeDraftStartState_NativeSubmitted extends BridgeDraftStartState {
  const BridgeDraftStartState_NativeSubmitted({required this.response}): super._();


 final  StartNewThreadResponse response;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartState_NativeSubmittedCopyWith<BridgeDraftStartState_NativeSubmitted> get copyWith => _$BridgeDraftStartState_NativeSubmittedCopyWithImpl<BridgeDraftStartState_NativeSubmitted>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartState_NativeSubmitted&&(identical(other.response, response) || other.response == response));
}


@override
int get hashCode {
    return Object.hash(runtimeType,response);
}

@override
String toString() {
    return 'BridgeDraftStartState.nativeSubmitted(response: $response)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartState_NativeSubmittedCopyWith<$Res> implements $BridgeDraftStartStateCopyWith<$Res> {
  factory $BridgeDraftStartState_NativeSubmittedCopyWith(BridgeDraftStartState_NativeSubmitted value, $Res Function(BridgeDraftStartState_NativeSubmitted) _then) = _$BridgeDraftStartState_NativeSubmittedCopyWithImpl;
@useResult
$Res call({
 StartNewThreadResponse response
});




}
/// @nodoc
class _$BridgeDraftStartState_NativeSubmittedCopyWithImpl<$Res>
    implements $BridgeDraftStartState_NativeSubmittedCopyWith<$Res> {
  _$BridgeDraftStartState_NativeSubmittedCopyWithImpl(this._self, this._then);

  final BridgeDraftStartState_NativeSubmitted _self;
  final $Res Function(BridgeDraftStartState_NativeSubmitted) _then;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? response = null,}) {
  return _then(BridgeDraftStartState_NativeSubmitted(
response: null == response ? _self.response : response // ignore: cast_nullable_to_non_nullable
as StartNewThreadResponse,
  ));
}


}

/// @nodoc


class BridgeDraftStartState_NativeNeedsInput extends BridgeDraftStartState {
  const BridgeDraftStartState_NativeNeedsInput({required this.thread, required this.error}): super._();


 final  BridgeThread thread;
 final  BridgeError error;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartState_NativeNeedsInputCopyWith<BridgeDraftStartState_NativeNeedsInput> get copyWith => _$BridgeDraftStartState_NativeNeedsInputCopyWithImpl<BridgeDraftStartState_NativeNeedsInput>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartState_NativeNeedsInput&&(identical(other.thread, thread) || other.thread == thread)&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode {
    return Object.hash(runtimeType,thread,error);
}

@override
String toString() {
    return 'BridgeDraftStartState.nativeNeedsInput(thread: $thread, error: $error)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartState_NativeNeedsInputCopyWith<$Res> implements $BridgeDraftStartStateCopyWith<$Res> {
  factory $BridgeDraftStartState_NativeNeedsInputCopyWith(BridgeDraftStartState_NativeNeedsInput value, $Res Function(BridgeDraftStartState_NativeNeedsInput) _then) = _$BridgeDraftStartState_NativeNeedsInputCopyWithImpl;
@useResult
$Res call({
 BridgeThread thread, BridgeError error
});




}
/// @nodoc
class _$BridgeDraftStartState_NativeNeedsInputCopyWithImpl<$Res>
    implements $BridgeDraftStartState_NativeNeedsInputCopyWith<$Res> {
  _$BridgeDraftStartState_NativeNeedsInputCopyWithImpl(this._self, this._then);

  final BridgeDraftStartState_NativeNeedsInput _self;
  final $Res Function(BridgeDraftStartState_NativeNeedsInput) _then;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? thread = null,Object? error = null,}) {
  return _then(BridgeDraftStartState_NativeNeedsInput(
thread: null == thread ? _self.thread : thread // ignore: cast_nullable_to_non_nullable
as BridgeThread,error: null == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as BridgeError,
  ));
}


}

/// @nodoc


class BridgeDraftStartState_AcpSubmitted extends BridgeDraftStartState {
  const BridgeDraftStartState_AcpSubmitted({required this.target, required this.receipt}): super._();


 final  BridgeAcpSessionTarget target;
 final  BridgeAcpComposerReceipt receipt;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartState_AcpSubmittedCopyWith<BridgeDraftStartState_AcpSubmitted> get copyWith => _$BridgeDraftStartState_AcpSubmittedCopyWithImpl<BridgeDraftStartState_AcpSubmitted>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartState_AcpSubmitted&&(identical(other.target, target) || other.target == target)&&(identical(other.receipt, receipt) || other.receipt == receipt));
}


@override
int get hashCode {
    return Object.hash(runtimeType,target,receipt);
}

@override
String toString() {
    return 'BridgeDraftStartState.acpSubmitted(target: $target, receipt: $receipt)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartState_AcpSubmittedCopyWith<$Res> implements $BridgeDraftStartStateCopyWith<$Res> {
  factory $BridgeDraftStartState_AcpSubmittedCopyWith(BridgeDraftStartState_AcpSubmitted value, $Res Function(BridgeDraftStartState_AcpSubmitted) _then) = _$BridgeDraftStartState_AcpSubmittedCopyWithImpl;
@useResult
$Res call({
 BridgeAcpSessionTarget target, BridgeAcpComposerReceipt receipt
});




}
/// @nodoc
class _$BridgeDraftStartState_AcpSubmittedCopyWithImpl<$Res>
    implements $BridgeDraftStartState_AcpSubmittedCopyWith<$Res> {
  _$BridgeDraftStartState_AcpSubmittedCopyWithImpl(this._self, this._then);

  final BridgeDraftStartState_AcpSubmitted _self;
  final $Res Function(BridgeDraftStartState_AcpSubmitted) _then;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? target = null,Object? receipt = null,}) {
  return _then(BridgeDraftStartState_AcpSubmitted(
target: null == target ? _self.target : target // ignore: cast_nullable_to_non_nullable
as BridgeAcpSessionTarget,receipt: null == receipt ? _self.receipt : receipt // ignore: cast_nullable_to_non_nullable
as BridgeAcpComposerReceipt,
  ));
}


}

/// @nodoc


class BridgeDraftStartState_AcpNeedsInput extends BridgeDraftStartState {
  const BridgeDraftStartState_AcpNeedsInput({required this.threadId, required this.error}): super._();


 final  String threadId;
 final  BridgeAcpBusinessFailure error;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeDraftStartState_AcpNeedsInputCopyWith<BridgeDraftStartState_AcpNeedsInput> get copyWith => _$BridgeDraftStartState_AcpNeedsInputCopyWithImpl<BridgeDraftStartState_AcpNeedsInput>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeDraftStartState_AcpNeedsInput&&(identical(other.threadId, threadId) || other.threadId == threadId)&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode {
    return Object.hash(runtimeType,threadId,error);
}

@override
String toString() {
    return 'BridgeDraftStartState.acpNeedsInput(threadId: $threadId, error: $error)';
}


}

/// @nodoc
abstract mixin class $BridgeDraftStartState_AcpNeedsInputCopyWith<$Res> implements $BridgeDraftStartStateCopyWith<$Res> {
  factory $BridgeDraftStartState_AcpNeedsInputCopyWith(BridgeDraftStartState_AcpNeedsInput value, $Res Function(BridgeDraftStartState_AcpNeedsInput) _then) = _$BridgeDraftStartState_AcpNeedsInputCopyWithImpl;
@useResult
$Res call({
 String threadId, BridgeAcpBusinessFailure error
});




}
/// @nodoc
class _$BridgeDraftStartState_AcpNeedsInputCopyWithImpl<$Res>
    implements $BridgeDraftStartState_AcpNeedsInputCopyWith<$Res> {
  _$BridgeDraftStartState_AcpNeedsInputCopyWithImpl(this._self, this._then);

  final BridgeDraftStartState_AcpNeedsInput _self;
  final $Res Function(BridgeDraftStartState_AcpNeedsInput) _then;

/// Create a copy of BridgeDraftStartState
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? threadId = null,Object? error = null,}) {
  return _then(BridgeDraftStartState_AcpNeedsInput(
threadId: null == threadId ? _self.threadId : threadId // ignore: cast_nullable_to_non_nullable
as String,error: null == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as BridgeAcpBusinessFailure,
  ));
}


}

// dart format on
