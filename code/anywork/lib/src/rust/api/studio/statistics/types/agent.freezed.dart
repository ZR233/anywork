// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'agent.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeAgentStatisticsFeedEvent {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAgentStatisticsFeedEvent);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAgentStatisticsFeedEvent()';
}


}

/// @nodoc
class $BridgeAgentStatisticsFeedEventCopyWith<$Res>  {
$BridgeAgentStatisticsFeedEventCopyWith(BridgeAgentStatisticsFeedEvent _, $Res Function(BridgeAgentStatisticsFeedEvent) __);
}


/// Adds pattern-matching-related methods to [BridgeAgentStatisticsFeedEvent].
extension BridgeAgentStatisticsFeedEventPatterns on BridgeAgentStatisticsFeedEvent {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeAgentStatisticsFeedEvent_Snapshot value)?  snapshot,TResult Function( BridgeAgentStatisticsFeedEvent_Deleted value)?  deleted,TResult Function( BridgeAgentStatisticsFeedEvent_Failure value)?  failure,TResult Function( BridgeAgentStatisticsFeedEvent_Closed value)?  closed,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeAgentStatisticsFeedEvent_Snapshot() when snapshot != null:
return snapshot(_that);case BridgeAgentStatisticsFeedEvent_Deleted() when deleted != null:
return deleted(_that);case BridgeAgentStatisticsFeedEvent_Failure() when failure != null:
return failure(_that);case BridgeAgentStatisticsFeedEvent_Closed() when closed != null:
return closed(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeAgentStatisticsFeedEvent_Snapshot value)  snapshot,required TResult Function( BridgeAgentStatisticsFeedEvent_Deleted value)  deleted,required TResult Function( BridgeAgentStatisticsFeedEvent_Failure value)  failure,required TResult Function( BridgeAgentStatisticsFeedEvent_Closed value)  closed,}){
final _that = this;
switch (_that) {
case BridgeAgentStatisticsFeedEvent_Snapshot():
return snapshot(_that);case BridgeAgentStatisticsFeedEvent_Deleted():
return deleted(_that);case BridgeAgentStatisticsFeedEvent_Failure():
return failure(_that);case BridgeAgentStatisticsFeedEvent_Closed():
return closed(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeAgentStatisticsFeedEvent_Snapshot value)?  snapshot,TResult? Function( BridgeAgentStatisticsFeedEvent_Deleted value)?  deleted,TResult? Function( BridgeAgentStatisticsFeedEvent_Failure value)?  failure,TResult? Function( BridgeAgentStatisticsFeedEvent_Closed value)?  closed,}){
final _that = this;
switch (_that) {
case BridgeAgentStatisticsFeedEvent_Snapshot() when snapshot != null:
return snapshot(_that);case BridgeAgentStatisticsFeedEvent_Deleted() when deleted != null:
return deleted(_that);case BridgeAgentStatisticsFeedEvent_Failure() when failure != null:
return failure(_that);case BridgeAgentStatisticsFeedEvent_Closed() when closed != null:
return closed(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeAgentStatisticsSnapshot snapshot)?  snapshot,TResult Function( BridgeAgentKey agent,  BigInt revision)?  deleted,TResult Function( BridgeError error)?  failure,TResult Function()?  closed,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeAgentStatisticsFeedEvent_Snapshot() when snapshot != null:
return snapshot(_that.snapshot);case BridgeAgentStatisticsFeedEvent_Deleted() when deleted != null:
return deleted(_that.agent,_that.revision);case BridgeAgentStatisticsFeedEvent_Failure() when failure != null:
return failure(_that.error);case BridgeAgentStatisticsFeedEvent_Closed() when closed != null:
return closed();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeAgentStatisticsSnapshot snapshot)  snapshot,required TResult Function( BridgeAgentKey agent,  BigInt revision)  deleted,required TResult Function( BridgeError error)  failure,required TResult Function()  closed,}) {final _that = this;
switch (_that) {
case BridgeAgentStatisticsFeedEvent_Snapshot():
return snapshot(_that.snapshot);case BridgeAgentStatisticsFeedEvent_Deleted():
return deleted(_that.agent,_that.revision);case BridgeAgentStatisticsFeedEvent_Failure():
return failure(_that.error);case BridgeAgentStatisticsFeedEvent_Closed():
return closed();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeAgentStatisticsSnapshot snapshot)?  snapshot,TResult? Function( BridgeAgentKey agent,  BigInt revision)?  deleted,TResult? Function( BridgeError error)?  failure,TResult? Function()?  closed,}) {final _that = this;
switch (_that) {
case BridgeAgentStatisticsFeedEvent_Snapshot() when snapshot != null:
return snapshot(_that.snapshot);case BridgeAgentStatisticsFeedEvent_Deleted() when deleted != null:
return deleted(_that.agent,_that.revision);case BridgeAgentStatisticsFeedEvent_Failure() when failure != null:
return failure(_that.error);case BridgeAgentStatisticsFeedEvent_Closed() when closed != null:
return closed();case _:
  return null;

}
}

}

/// @nodoc


class BridgeAgentStatisticsFeedEvent_Snapshot extends BridgeAgentStatisticsFeedEvent {
  const BridgeAgentStatisticsFeedEvent_Snapshot({required this.snapshot}): super._();


 final  BridgeAgentStatisticsSnapshot snapshot;

/// Create a copy of BridgeAgentStatisticsFeedEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAgentStatisticsFeedEvent_SnapshotCopyWith<BridgeAgentStatisticsFeedEvent_Snapshot> get copyWith => _$BridgeAgentStatisticsFeedEvent_SnapshotCopyWithImpl<BridgeAgentStatisticsFeedEvent_Snapshot>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAgentStatisticsFeedEvent_Snapshot&&(identical(other.snapshot, snapshot) || other.snapshot == snapshot));
}


@override
int get hashCode {
    return Object.hash(runtimeType,snapshot);
}

@override
String toString() {
    return 'BridgeAgentStatisticsFeedEvent.snapshot(snapshot: $snapshot)';
}


}

/// @nodoc
abstract mixin class $BridgeAgentStatisticsFeedEvent_SnapshotCopyWith<$Res> implements $BridgeAgentStatisticsFeedEventCopyWith<$Res> {
  factory $BridgeAgentStatisticsFeedEvent_SnapshotCopyWith(BridgeAgentStatisticsFeedEvent_Snapshot value, $Res Function(BridgeAgentStatisticsFeedEvent_Snapshot) _then) = _$BridgeAgentStatisticsFeedEvent_SnapshotCopyWithImpl;
@useResult
$Res call({
 BridgeAgentStatisticsSnapshot snapshot
});




}
/// @nodoc
class _$BridgeAgentStatisticsFeedEvent_SnapshotCopyWithImpl<$Res>
    implements $BridgeAgentStatisticsFeedEvent_SnapshotCopyWith<$Res> {
  _$BridgeAgentStatisticsFeedEvent_SnapshotCopyWithImpl(this._self, this._then);

  final BridgeAgentStatisticsFeedEvent_Snapshot _self;
  final $Res Function(BridgeAgentStatisticsFeedEvent_Snapshot) _then;

/// Create a copy of BridgeAgentStatisticsFeedEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? snapshot = null,}) {
  return _then(BridgeAgentStatisticsFeedEvent_Snapshot(
snapshot: null == snapshot ? _self.snapshot : snapshot // ignore: cast_nullable_to_non_nullable
as BridgeAgentStatisticsSnapshot,
  ));
}


}

/// @nodoc


class BridgeAgentStatisticsFeedEvent_Deleted extends BridgeAgentStatisticsFeedEvent {
  const BridgeAgentStatisticsFeedEvent_Deleted({required this.agent, required this.revision}): super._();


 final  BridgeAgentKey agent;
 final  BigInt revision;

/// Create a copy of BridgeAgentStatisticsFeedEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAgentStatisticsFeedEvent_DeletedCopyWith<BridgeAgentStatisticsFeedEvent_Deleted> get copyWith => _$BridgeAgentStatisticsFeedEvent_DeletedCopyWithImpl<BridgeAgentStatisticsFeedEvent_Deleted>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAgentStatisticsFeedEvent_Deleted&&(identical(other.agent, agent) || other.agent == agent)&&(identical(other.revision, revision) || other.revision == revision));
}


@override
int get hashCode {
    return Object.hash(runtimeType,agent,revision);
}

@override
String toString() {
    return 'BridgeAgentStatisticsFeedEvent.deleted(agent: $agent, revision: $revision)';
}


}

/// @nodoc
abstract mixin class $BridgeAgentStatisticsFeedEvent_DeletedCopyWith<$Res> implements $BridgeAgentStatisticsFeedEventCopyWith<$Res> {
  factory $BridgeAgentStatisticsFeedEvent_DeletedCopyWith(BridgeAgentStatisticsFeedEvent_Deleted value, $Res Function(BridgeAgentStatisticsFeedEvent_Deleted) _then) = _$BridgeAgentStatisticsFeedEvent_DeletedCopyWithImpl;
@useResult
$Res call({
 BridgeAgentKey agent, BigInt revision
});




}
/// @nodoc
class _$BridgeAgentStatisticsFeedEvent_DeletedCopyWithImpl<$Res>
    implements $BridgeAgentStatisticsFeedEvent_DeletedCopyWith<$Res> {
  _$BridgeAgentStatisticsFeedEvent_DeletedCopyWithImpl(this._self, this._then);

  final BridgeAgentStatisticsFeedEvent_Deleted _self;
  final $Res Function(BridgeAgentStatisticsFeedEvent_Deleted) _then;

/// Create a copy of BridgeAgentStatisticsFeedEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? agent = null,Object? revision = null,}) {
  return _then(BridgeAgentStatisticsFeedEvent_Deleted(
agent: null == agent ? _self.agent : agent // ignore: cast_nullable_to_non_nullable
as BridgeAgentKey,revision: null == revision ? _self.revision : revision // ignore: cast_nullable_to_non_nullable
as BigInt,
  ));
}


}

/// @nodoc


class BridgeAgentStatisticsFeedEvent_Failure extends BridgeAgentStatisticsFeedEvent {
  const BridgeAgentStatisticsFeedEvent_Failure({required this.error}): super._();


 final  BridgeError error;

/// Create a copy of BridgeAgentStatisticsFeedEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAgentStatisticsFeedEvent_FailureCopyWith<BridgeAgentStatisticsFeedEvent_Failure> get copyWith => _$BridgeAgentStatisticsFeedEvent_FailureCopyWithImpl<BridgeAgentStatisticsFeedEvent_Failure>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAgentStatisticsFeedEvent_Failure&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode {
    return Object.hash(runtimeType,error);
}

@override
String toString() {
    return 'BridgeAgentStatisticsFeedEvent.failure(error: $error)';
}


}

/// @nodoc
abstract mixin class $BridgeAgentStatisticsFeedEvent_FailureCopyWith<$Res> implements $BridgeAgentStatisticsFeedEventCopyWith<$Res> {
  factory $BridgeAgentStatisticsFeedEvent_FailureCopyWith(BridgeAgentStatisticsFeedEvent_Failure value, $Res Function(BridgeAgentStatisticsFeedEvent_Failure) _then) = _$BridgeAgentStatisticsFeedEvent_FailureCopyWithImpl;
@useResult
$Res call({
 BridgeError error
});




}
/// @nodoc
class _$BridgeAgentStatisticsFeedEvent_FailureCopyWithImpl<$Res>
    implements $BridgeAgentStatisticsFeedEvent_FailureCopyWith<$Res> {
  _$BridgeAgentStatisticsFeedEvent_FailureCopyWithImpl(this._self, this._then);

  final BridgeAgentStatisticsFeedEvent_Failure _self;
  final $Res Function(BridgeAgentStatisticsFeedEvent_Failure) _then;

/// Create a copy of BridgeAgentStatisticsFeedEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? error = null,}) {
  return _then(BridgeAgentStatisticsFeedEvent_Failure(
error: null == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as BridgeError,
  ));
}


}

/// @nodoc


class BridgeAgentStatisticsFeedEvent_Closed extends BridgeAgentStatisticsFeedEvent {
  const BridgeAgentStatisticsFeedEvent_Closed(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAgentStatisticsFeedEvent_Closed);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAgentStatisticsFeedEvent.closed()';
}


}




// dart format on
