// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'shutdown.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeExitIntent {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeExitIntent);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeExitIntent()';
}


}

/// @nodoc
class $BridgeExitIntentCopyWith<$Res>  {
$BridgeExitIntentCopyWith(BridgeExitIntent _, $Res Function(BridgeExitIntent) __);
}


/// Adds pattern-matching-related methods to [BridgeExitIntent].
extension BridgeExitIntentPatterns on BridgeExitIntent {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeExitIntent_Exit value)?  exit,TResult Function( BridgeExitIntent_UpdateRestart value)?  updateRestart,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeExitIntent_Exit() when exit != null:
return exit(_that);case BridgeExitIntent_UpdateRestart() when updateRestart != null:
return updateRestart(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeExitIntent_Exit value)  exit,required TResult Function( BridgeExitIntent_UpdateRestart value)  updateRestart,}){
final _that = this;
switch (_that) {
case BridgeExitIntent_Exit():
return exit(_that);case BridgeExitIntent_UpdateRestart():
return updateRestart(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeExitIntent_Exit value)?  exit,TResult? Function( BridgeExitIntent_UpdateRestart value)?  updateRestart,}){
final _that = this;
switch (_that) {
case BridgeExitIntent_Exit() when exit != null:
return exit(_that);case BridgeExitIntent_UpdateRestart() when updateRestart != null:
return updateRestart(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  exit,TResult Function( String version)?  updateRestart,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeExitIntent_Exit() when exit != null:
return exit();case BridgeExitIntent_UpdateRestart() when updateRestart != null:
return updateRestart(_that.version);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  exit,required TResult Function( String version)  updateRestart,}) {final _that = this;
switch (_that) {
case BridgeExitIntent_Exit():
return exit();case BridgeExitIntent_UpdateRestart():
return updateRestart(_that.version);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  exit,TResult? Function( String version)?  updateRestart,}) {final _that = this;
switch (_that) {
case BridgeExitIntent_Exit() when exit != null:
return exit();case BridgeExitIntent_UpdateRestart() when updateRestart != null:
return updateRestart(_that.version);case _:
  return null;

}
}

}

/// @nodoc


class BridgeExitIntent_Exit extends BridgeExitIntent {
  const BridgeExitIntent_Exit(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeExitIntent_Exit);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeExitIntent.exit()';
}


}




/// @nodoc


class BridgeExitIntent_UpdateRestart extends BridgeExitIntent {
  const BridgeExitIntent_UpdateRestart({required this.version}): super._();


 final  String version;

/// Create a copy of BridgeExitIntent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeExitIntent_UpdateRestartCopyWith<BridgeExitIntent_UpdateRestart> get copyWith => _$BridgeExitIntent_UpdateRestartCopyWithImpl<BridgeExitIntent_UpdateRestart>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeExitIntent_UpdateRestart&&(identical(other.version, version) || other.version == version));
}


@override
int get hashCode {
    return Object.hash(runtimeType,version);
}

@override
String toString() {
    return 'BridgeExitIntent.updateRestart(version: $version)';
}


}

/// @nodoc
abstract mixin class $BridgeExitIntent_UpdateRestartCopyWith<$Res> implements $BridgeExitIntentCopyWith<$Res> {
  factory $BridgeExitIntent_UpdateRestartCopyWith(BridgeExitIntent_UpdateRestart value, $Res Function(BridgeExitIntent_UpdateRestart) _then) = _$BridgeExitIntent_UpdateRestartCopyWithImpl;
@useResult
$Res call({
 String version
});




}
/// @nodoc
class _$BridgeExitIntent_UpdateRestartCopyWithImpl<$Res>
    implements $BridgeExitIntent_UpdateRestartCopyWith<$Res> {
  _$BridgeExitIntent_UpdateRestartCopyWithImpl(this._self, this._then);

  final BridgeExitIntent_UpdateRestart _self;
  final $Res Function(BridgeExitIntent_UpdateRestart) _then;

/// Create a copy of BridgeExitIntent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? version = null,}) {
  return _then(BridgeExitIntent_UpdateRestart(
version: null == version ? _self.version : version // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc
mixin _$BridgePendingPersistence {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgePendingPersistence);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgePendingPersistence()';
}


}

/// @nodoc
class $BridgePendingPersistenceCopyWith<$Res>  {
$BridgePendingPersistenceCopyWith(BridgePendingPersistence _, $Res Function(BridgePendingPersistence) __);
}


/// Adds pattern-matching-related methods to [BridgePendingPersistence].
extension BridgePendingPersistencePatterns on BridgePendingPersistence {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgePendingPersistence_Unknown value)?  unknown,TResult Function( BridgePendingPersistence_Pending value)?  pending,TResult Function( BridgePendingPersistence_Drained value)?  drained,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgePendingPersistence_Unknown() when unknown != null:
return unknown(_that);case BridgePendingPersistence_Pending() when pending != null:
return pending(_that);case BridgePendingPersistence_Drained() when drained != null:
return drained(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgePendingPersistence_Unknown value)  unknown,required TResult Function( BridgePendingPersistence_Pending value)  pending,required TResult Function( BridgePendingPersistence_Drained value)  drained,}){
final _that = this;
switch (_that) {
case BridgePendingPersistence_Unknown():
return unknown(_that);case BridgePendingPersistence_Pending():
return pending(_that);case BridgePendingPersistence_Drained():
return drained(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgePendingPersistence_Unknown value)?  unknown,TResult? Function( BridgePendingPersistence_Pending value)?  pending,TResult? Function( BridgePendingPersistence_Drained value)?  drained,}){
final _that = this;
switch (_that) {
case BridgePendingPersistence_Unknown() when unknown != null:
return unknown(_that);case BridgePendingPersistence_Pending() when pending != null:
return pending(_that);case BridgePendingPersistence_Drained() when drained != null:
return drained(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  unknown,TResult Function( BigInt count)?  pending,TResult Function()?  drained,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgePendingPersistence_Unknown() when unknown != null:
return unknown();case BridgePendingPersistence_Pending() when pending != null:
return pending(_that.count);case BridgePendingPersistence_Drained() when drained != null:
return drained();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  unknown,required TResult Function( BigInt count)  pending,required TResult Function()  drained,}) {final _that = this;
switch (_that) {
case BridgePendingPersistence_Unknown():
return unknown();case BridgePendingPersistence_Pending():
return pending(_that.count);case BridgePendingPersistence_Drained():
return drained();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  unknown,TResult? Function( BigInt count)?  pending,TResult? Function()?  drained,}) {final _that = this;
switch (_that) {
case BridgePendingPersistence_Unknown() when unknown != null:
return unknown();case BridgePendingPersistence_Pending() when pending != null:
return pending(_that.count);case BridgePendingPersistence_Drained() when drained != null:
return drained();case _:
  return null;

}
}

}

/// @nodoc


class BridgePendingPersistence_Unknown extends BridgePendingPersistence {
  const BridgePendingPersistence_Unknown(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgePendingPersistence_Unknown);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgePendingPersistence.unknown()';
}


}




/// @nodoc


class BridgePendingPersistence_Pending extends BridgePendingPersistence {
  const BridgePendingPersistence_Pending({required this.count}): super._();


 final  BigInt count;

/// Create a copy of BridgePendingPersistence
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgePendingPersistence_PendingCopyWith<BridgePendingPersistence_Pending> get copyWith => _$BridgePendingPersistence_PendingCopyWithImpl<BridgePendingPersistence_Pending>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgePendingPersistence_Pending&&(identical(other.count, count) || other.count == count));
}


@override
int get hashCode {
    return Object.hash(runtimeType,count);
}

@override
String toString() {
    return 'BridgePendingPersistence.pending(count: $count)';
}


}

/// @nodoc
abstract mixin class $BridgePendingPersistence_PendingCopyWith<$Res> implements $BridgePendingPersistenceCopyWith<$Res> {
  factory $BridgePendingPersistence_PendingCopyWith(BridgePendingPersistence_Pending value, $Res Function(BridgePendingPersistence_Pending) _then) = _$BridgePendingPersistence_PendingCopyWithImpl;
@useResult
$Res call({
 BigInt count
});




}
/// @nodoc
class _$BridgePendingPersistence_PendingCopyWithImpl<$Res>
    implements $BridgePendingPersistence_PendingCopyWith<$Res> {
  _$BridgePendingPersistence_PendingCopyWithImpl(this._self, this._then);

  final BridgePendingPersistence_Pending _self;
  final $Res Function(BridgePendingPersistence_Pending) _then;

/// Create a copy of BridgePendingPersistence
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? count = null,}) {
  return _then(BridgePendingPersistence_Pending(
count: null == count ? _self.count : count // ignore: cast_nullable_to_non_nullable
as BigInt,
  ));
}


}

/// @nodoc


class BridgePendingPersistence_Drained extends BridgePendingPersistence {
  const BridgePendingPersistence_Drained(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgePendingPersistence_Drained);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgePendingPersistence.drained()';
}


}




/// @nodoc
mixin _$BridgeShutdownProgress {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress()';
}


}

/// @nodoc
class $BridgeShutdownProgressCopyWith<$Res>  {
$BridgeShutdownProgressCopyWith(BridgeShutdownProgress _, $Res Function(BridgeShutdownProgress) __);
}


/// Adds pattern-matching-related methods to [BridgeShutdownProgress].
extension BridgeShutdownProgressPatterns on BridgeShutdownProgress {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeShutdownProgress_StoppingSubscriptions value)?  stoppingSubscriptions,TResult Function( BridgeShutdownProgress_CancellingTurns value)?  cancellingTurns,TResult Function( BridgeShutdownProgress_FlushingPersistence value)?  flushingPersistence,TResult Function( BridgeShutdownProgress_StoppingAgents value)?  stoppingAgents,TResult Function( BridgeShutdownProgress_StoppingMcp value)?  stoppingMcp,TResult Function( BridgeShutdownProgress_StoppingLsp value)?  stoppingLsp,TResult Function( BridgeShutdownProgress_ClosingStores value)?  closingStores,TResult Function( BridgeShutdownProgress_Stopped value)?  stopped,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeShutdownProgress_StoppingSubscriptions() when stoppingSubscriptions != null:
return stoppingSubscriptions(_that);case BridgeShutdownProgress_CancellingTurns() when cancellingTurns != null:
return cancellingTurns(_that);case BridgeShutdownProgress_FlushingPersistence() when flushingPersistence != null:
return flushingPersistence(_that);case BridgeShutdownProgress_StoppingAgents() when stoppingAgents != null:
return stoppingAgents(_that);case BridgeShutdownProgress_StoppingMcp() when stoppingMcp != null:
return stoppingMcp(_that);case BridgeShutdownProgress_StoppingLsp() when stoppingLsp != null:
return stoppingLsp(_that);case BridgeShutdownProgress_ClosingStores() when closingStores != null:
return closingStores(_that);case BridgeShutdownProgress_Stopped() when stopped != null:
return stopped(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeShutdownProgress_StoppingSubscriptions value)  stoppingSubscriptions,required TResult Function( BridgeShutdownProgress_CancellingTurns value)  cancellingTurns,required TResult Function( BridgeShutdownProgress_FlushingPersistence value)  flushingPersistence,required TResult Function( BridgeShutdownProgress_StoppingAgents value)  stoppingAgents,required TResult Function( BridgeShutdownProgress_StoppingMcp value)  stoppingMcp,required TResult Function( BridgeShutdownProgress_StoppingLsp value)  stoppingLsp,required TResult Function( BridgeShutdownProgress_ClosingStores value)  closingStores,required TResult Function( BridgeShutdownProgress_Stopped value)  stopped,}){
final _that = this;
switch (_that) {
case BridgeShutdownProgress_StoppingSubscriptions():
return stoppingSubscriptions(_that);case BridgeShutdownProgress_CancellingTurns():
return cancellingTurns(_that);case BridgeShutdownProgress_FlushingPersistence():
return flushingPersistence(_that);case BridgeShutdownProgress_StoppingAgents():
return stoppingAgents(_that);case BridgeShutdownProgress_StoppingMcp():
return stoppingMcp(_that);case BridgeShutdownProgress_StoppingLsp():
return stoppingLsp(_that);case BridgeShutdownProgress_ClosingStores():
return closingStores(_that);case BridgeShutdownProgress_Stopped():
return stopped(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeShutdownProgress_StoppingSubscriptions value)?  stoppingSubscriptions,TResult? Function( BridgeShutdownProgress_CancellingTurns value)?  cancellingTurns,TResult? Function( BridgeShutdownProgress_FlushingPersistence value)?  flushingPersistence,TResult? Function( BridgeShutdownProgress_StoppingAgents value)?  stoppingAgents,TResult? Function( BridgeShutdownProgress_StoppingMcp value)?  stoppingMcp,TResult? Function( BridgeShutdownProgress_StoppingLsp value)?  stoppingLsp,TResult? Function( BridgeShutdownProgress_ClosingStores value)?  closingStores,TResult? Function( BridgeShutdownProgress_Stopped value)?  stopped,}){
final _that = this;
switch (_that) {
case BridgeShutdownProgress_StoppingSubscriptions() when stoppingSubscriptions != null:
return stoppingSubscriptions(_that);case BridgeShutdownProgress_CancellingTurns() when cancellingTurns != null:
return cancellingTurns(_that);case BridgeShutdownProgress_FlushingPersistence() when flushingPersistence != null:
return flushingPersistence(_that);case BridgeShutdownProgress_StoppingAgents() when stoppingAgents != null:
return stoppingAgents(_that);case BridgeShutdownProgress_StoppingMcp() when stoppingMcp != null:
return stoppingMcp(_that);case BridgeShutdownProgress_StoppingLsp() when stoppingLsp != null:
return stoppingLsp(_that);case BridgeShutdownProgress_ClosingStores() when closingStores != null:
return closingStores(_that);case BridgeShutdownProgress_Stopped() when stopped != null:
return stopped(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  stoppingSubscriptions,TResult Function()?  cancellingTurns,TResult Function( BigInt pendingCommits)?  flushingPersistence,TResult Function()?  stoppingAgents,TResult Function()?  stoppingMcp,TResult Function()?  stoppingLsp,TResult Function()?  closingStores,TResult Function()?  stopped,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeShutdownProgress_StoppingSubscriptions() when stoppingSubscriptions != null:
return stoppingSubscriptions();case BridgeShutdownProgress_CancellingTurns() when cancellingTurns != null:
return cancellingTurns();case BridgeShutdownProgress_FlushingPersistence() when flushingPersistence != null:
return flushingPersistence(_that.pendingCommits);case BridgeShutdownProgress_StoppingAgents() when stoppingAgents != null:
return stoppingAgents();case BridgeShutdownProgress_StoppingMcp() when stoppingMcp != null:
return stoppingMcp();case BridgeShutdownProgress_StoppingLsp() when stoppingLsp != null:
return stoppingLsp();case BridgeShutdownProgress_ClosingStores() when closingStores != null:
return closingStores();case BridgeShutdownProgress_Stopped() when stopped != null:
return stopped();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  stoppingSubscriptions,required TResult Function()  cancellingTurns,required TResult Function( BigInt pendingCommits)  flushingPersistence,required TResult Function()  stoppingAgents,required TResult Function()  stoppingMcp,required TResult Function()  stoppingLsp,required TResult Function()  closingStores,required TResult Function()  stopped,}) {final _that = this;
switch (_that) {
case BridgeShutdownProgress_StoppingSubscriptions():
return stoppingSubscriptions();case BridgeShutdownProgress_CancellingTurns():
return cancellingTurns();case BridgeShutdownProgress_FlushingPersistence():
return flushingPersistence(_that.pendingCommits);case BridgeShutdownProgress_StoppingAgents():
return stoppingAgents();case BridgeShutdownProgress_StoppingMcp():
return stoppingMcp();case BridgeShutdownProgress_StoppingLsp():
return stoppingLsp();case BridgeShutdownProgress_ClosingStores():
return closingStores();case BridgeShutdownProgress_Stopped():
return stopped();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  stoppingSubscriptions,TResult? Function()?  cancellingTurns,TResult? Function( BigInt pendingCommits)?  flushingPersistence,TResult? Function()?  stoppingAgents,TResult? Function()?  stoppingMcp,TResult? Function()?  stoppingLsp,TResult? Function()?  closingStores,TResult? Function()?  stopped,}) {final _that = this;
switch (_that) {
case BridgeShutdownProgress_StoppingSubscriptions() when stoppingSubscriptions != null:
return stoppingSubscriptions();case BridgeShutdownProgress_CancellingTurns() when cancellingTurns != null:
return cancellingTurns();case BridgeShutdownProgress_FlushingPersistence() when flushingPersistence != null:
return flushingPersistence(_that.pendingCommits);case BridgeShutdownProgress_StoppingAgents() when stoppingAgents != null:
return stoppingAgents();case BridgeShutdownProgress_StoppingMcp() when stoppingMcp != null:
return stoppingMcp();case BridgeShutdownProgress_StoppingLsp() when stoppingLsp != null:
return stoppingLsp();case BridgeShutdownProgress_ClosingStores() when closingStores != null:
return closingStores();case BridgeShutdownProgress_Stopped() when stopped != null:
return stopped();case _:
  return null;

}
}

}

/// @nodoc


class BridgeShutdownProgress_StoppingSubscriptions extends BridgeShutdownProgress {
  const BridgeShutdownProgress_StoppingSubscriptions(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_StoppingSubscriptions);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress.stoppingSubscriptions()';
}


}




/// @nodoc


class BridgeShutdownProgress_CancellingTurns extends BridgeShutdownProgress {
  const BridgeShutdownProgress_CancellingTurns(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_CancellingTurns);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress.cancellingTurns()';
}


}




/// @nodoc


class BridgeShutdownProgress_FlushingPersistence extends BridgeShutdownProgress {
  const BridgeShutdownProgress_FlushingPersistence({required this.pendingCommits}): super._();


 final  BigInt pendingCommits;

/// Create a copy of BridgeShutdownProgress
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeShutdownProgress_FlushingPersistenceCopyWith<BridgeShutdownProgress_FlushingPersistence> get copyWith => _$BridgeShutdownProgress_FlushingPersistenceCopyWithImpl<BridgeShutdownProgress_FlushingPersistence>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_FlushingPersistence&&(identical(other.pendingCommits, pendingCommits) || other.pendingCommits == pendingCommits));
}


@override
int get hashCode {
    return Object.hash(runtimeType,pendingCommits);
}

@override
String toString() {
    return 'BridgeShutdownProgress.flushingPersistence(pendingCommits: $pendingCommits)';
}


}

/// @nodoc
abstract mixin class $BridgeShutdownProgress_FlushingPersistenceCopyWith<$Res> implements $BridgeShutdownProgressCopyWith<$Res> {
  factory $BridgeShutdownProgress_FlushingPersistenceCopyWith(BridgeShutdownProgress_FlushingPersistence value, $Res Function(BridgeShutdownProgress_FlushingPersistence) _then) = _$BridgeShutdownProgress_FlushingPersistenceCopyWithImpl;
@useResult
$Res call({
 BigInt pendingCommits
});




}
/// @nodoc
class _$BridgeShutdownProgress_FlushingPersistenceCopyWithImpl<$Res>
    implements $BridgeShutdownProgress_FlushingPersistenceCopyWith<$Res> {
  _$BridgeShutdownProgress_FlushingPersistenceCopyWithImpl(this._self, this._then);

  final BridgeShutdownProgress_FlushingPersistence _self;
  final $Res Function(BridgeShutdownProgress_FlushingPersistence) _then;

/// Create a copy of BridgeShutdownProgress
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? pendingCommits = null,}) {
  return _then(BridgeShutdownProgress_FlushingPersistence(
pendingCommits: null == pendingCommits ? _self.pendingCommits : pendingCommits // ignore: cast_nullable_to_non_nullable
as BigInt,
  ));
}


}

/// @nodoc


class BridgeShutdownProgress_StoppingAgents extends BridgeShutdownProgress {
  const BridgeShutdownProgress_StoppingAgents(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_StoppingAgents);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress.stoppingAgents()';
}


}




/// @nodoc


class BridgeShutdownProgress_StoppingMcp extends BridgeShutdownProgress {
  const BridgeShutdownProgress_StoppingMcp(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_StoppingMcp);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress.stoppingMcp()';
}


}




/// @nodoc


class BridgeShutdownProgress_StoppingLsp extends BridgeShutdownProgress {
  const BridgeShutdownProgress_StoppingLsp(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_StoppingLsp);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress.stoppingLsp()';
}


}




/// @nodoc


class BridgeShutdownProgress_ClosingStores extends BridgeShutdownProgress {
  const BridgeShutdownProgress_ClosingStores(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_ClosingStores);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress.closingStores()';
}


}




/// @nodoc


class BridgeShutdownProgress_Stopped extends BridgeShutdownProgress {
  const BridgeShutdownProgress_Stopped(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeShutdownProgress_Stopped);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeShutdownProgress.stopped()';
}


}




/// @nodoc
mixin _$BridgeUpdateHandoff {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeUpdateHandoff);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeUpdateHandoff()';
}


}

/// @nodoc
class $BridgeUpdateHandoffCopyWith<$Res>  {
$BridgeUpdateHandoffCopyWith(BridgeUpdateHandoff _, $Res Function(BridgeUpdateHandoff) __);
}


/// Adds pattern-matching-related methods to [BridgeUpdateHandoff].
extension BridgeUpdateHandoffPatterns on BridgeUpdateHandoff {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeUpdateHandoff_NotRequested value)?  notRequested,TResult Function( BridgeUpdateHandoff_Launched value)?  launched,TResult Function( BridgeUpdateHandoff_Failed value)?  failed,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeUpdateHandoff_NotRequested() when notRequested != null:
return notRequested(_that);case BridgeUpdateHandoff_Launched() when launched != null:
return launched(_that);case BridgeUpdateHandoff_Failed() when failed != null:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeUpdateHandoff_NotRequested value)  notRequested,required TResult Function( BridgeUpdateHandoff_Launched value)  launched,required TResult Function( BridgeUpdateHandoff_Failed value)  failed,}){
final _that = this;
switch (_that) {
case BridgeUpdateHandoff_NotRequested():
return notRequested(_that);case BridgeUpdateHandoff_Launched():
return launched(_that);case BridgeUpdateHandoff_Failed():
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeUpdateHandoff_NotRequested value)?  notRequested,TResult? Function( BridgeUpdateHandoff_Launched value)?  launched,TResult? Function( BridgeUpdateHandoff_Failed value)?  failed,}){
final _that = this;
switch (_that) {
case BridgeUpdateHandoff_NotRequested() when notRequested != null:
return notRequested(_that);case BridgeUpdateHandoff_Launched() when launched != null:
return launched(_that);case BridgeUpdateHandoff_Failed() when failed != null:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  notRequested,TResult Function( String version)?  launched,TResult Function( BridgeStateError error)?  failed,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeUpdateHandoff_NotRequested() when notRequested != null:
return notRequested();case BridgeUpdateHandoff_Launched() when launched != null:
return launched(_that.version);case BridgeUpdateHandoff_Failed() when failed != null:
return failed(_that.error);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  notRequested,required TResult Function( String version)  launched,required TResult Function( BridgeStateError error)  failed,}) {final _that = this;
switch (_that) {
case BridgeUpdateHandoff_NotRequested():
return notRequested();case BridgeUpdateHandoff_Launched():
return launched(_that.version);case BridgeUpdateHandoff_Failed():
return failed(_that.error);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  notRequested,TResult? Function( String version)?  launched,TResult? Function( BridgeStateError error)?  failed,}) {final _that = this;
switch (_that) {
case BridgeUpdateHandoff_NotRequested() when notRequested != null:
return notRequested();case BridgeUpdateHandoff_Launched() when launched != null:
return launched(_that.version);case BridgeUpdateHandoff_Failed() when failed != null:
return failed(_that.error);case _:
  return null;

}
}

}

/// @nodoc


class BridgeUpdateHandoff_NotRequested extends BridgeUpdateHandoff {
  const BridgeUpdateHandoff_NotRequested(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeUpdateHandoff_NotRequested);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeUpdateHandoff.notRequested()';
}


}




/// @nodoc


class BridgeUpdateHandoff_Launched extends BridgeUpdateHandoff {
  const BridgeUpdateHandoff_Launched({required this.version}): super._();


 final  String version;

/// Create a copy of BridgeUpdateHandoff
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeUpdateHandoff_LaunchedCopyWith<BridgeUpdateHandoff_Launched> get copyWith => _$BridgeUpdateHandoff_LaunchedCopyWithImpl<BridgeUpdateHandoff_Launched>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeUpdateHandoff_Launched&&(identical(other.version, version) || other.version == version));
}


@override
int get hashCode {
    return Object.hash(runtimeType,version);
}

@override
String toString() {
    return 'BridgeUpdateHandoff.launched(version: $version)';
}


}

/// @nodoc
abstract mixin class $BridgeUpdateHandoff_LaunchedCopyWith<$Res> implements $BridgeUpdateHandoffCopyWith<$Res> {
  factory $BridgeUpdateHandoff_LaunchedCopyWith(BridgeUpdateHandoff_Launched value, $Res Function(BridgeUpdateHandoff_Launched) _then) = _$BridgeUpdateHandoff_LaunchedCopyWithImpl;
@useResult
$Res call({
 String version
});




}
/// @nodoc
class _$BridgeUpdateHandoff_LaunchedCopyWithImpl<$Res>
    implements $BridgeUpdateHandoff_LaunchedCopyWith<$Res> {
  _$BridgeUpdateHandoff_LaunchedCopyWithImpl(this._self, this._then);

  final BridgeUpdateHandoff_Launched _self;
  final $Res Function(BridgeUpdateHandoff_Launched) _then;

/// Create a copy of BridgeUpdateHandoff
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? version = null,}) {
  return _then(BridgeUpdateHandoff_Launched(
version: null == version ? _self.version : version // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeUpdateHandoff_Failed extends BridgeUpdateHandoff {
  const BridgeUpdateHandoff_Failed({required this.error}): super._();


 final  BridgeStateError error;

/// Create a copy of BridgeUpdateHandoff
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeUpdateHandoff_FailedCopyWith<BridgeUpdateHandoff_Failed> get copyWith => _$BridgeUpdateHandoff_FailedCopyWithImpl<BridgeUpdateHandoff_Failed>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeUpdateHandoff_Failed&&(identical(other.error, error) || other.error == error));
}


@override
int get hashCode {
    return Object.hash(runtimeType,error);
}

@override
String toString() {
    return 'BridgeUpdateHandoff.failed(error: $error)';
}


}

/// @nodoc
abstract mixin class $BridgeUpdateHandoff_FailedCopyWith<$Res> implements $BridgeUpdateHandoffCopyWith<$Res> {
  factory $BridgeUpdateHandoff_FailedCopyWith(BridgeUpdateHandoff_Failed value, $Res Function(BridgeUpdateHandoff_Failed) _then) = _$BridgeUpdateHandoff_FailedCopyWithImpl;
@useResult
$Res call({
 BridgeStateError error
});




}
/// @nodoc
class _$BridgeUpdateHandoff_FailedCopyWithImpl<$Res>
    implements $BridgeUpdateHandoff_FailedCopyWith<$Res> {
  _$BridgeUpdateHandoff_FailedCopyWithImpl(this._self, this._then);

  final BridgeUpdateHandoff_Failed _self;
  final $Res Function(BridgeUpdateHandoff_Failed) _then;

/// Create a copy of BridgeUpdateHandoff
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? error = null,}) {
  return _then(BridgeUpdateHandoff_Failed(
error: null == error ? _self.error : error // ignore: cast_nullable_to_non_nullable
as BridgeStateError,
  ));
}


}

// dart format on
