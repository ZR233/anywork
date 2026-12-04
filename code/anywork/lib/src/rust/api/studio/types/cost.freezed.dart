// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'cost.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeCostGroupKey {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostGroupKey);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeCostGroupKey()';
}


}

/// @nodoc
class $BridgeCostGroupKeyCopyWith<$Res>  {
$BridgeCostGroupKeyCopyWith(BridgeCostGroupKey _, $Res Function(BridgeCostGroupKey) __);
}


/// Adds pattern-matching-related methods to [BridgeCostGroupKey].
extension BridgeCostGroupKeyPatterns on BridgeCostGroupKey {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeCostGroupKey_Agent value)?  agent,TResult Function( BridgeCostGroupKey_Account value)?  account,TResult Function( BridgeCostGroupKey_Model value)?  model,TResult Function( BridgeCostGroupKey_Purpose value)?  purpose,TResult Function( BridgeCostGroupKey_Day value)?  day,TResult Function( BridgeCostGroupKey_Unattributed value)?  unattributed,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeCostGroupKey_Agent() when agent != null:
return agent(_that);case BridgeCostGroupKey_Account() when account != null:
return account(_that);case BridgeCostGroupKey_Model() when model != null:
return model(_that);case BridgeCostGroupKey_Purpose() when purpose != null:
return purpose(_that);case BridgeCostGroupKey_Day() when day != null:
return day(_that);case BridgeCostGroupKey_Unattributed() when unattributed != null:
return unattributed(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeCostGroupKey_Agent value)  agent,required TResult Function( BridgeCostGroupKey_Account value)  account,required TResult Function( BridgeCostGroupKey_Model value)  model,required TResult Function( BridgeCostGroupKey_Purpose value)  purpose,required TResult Function( BridgeCostGroupKey_Day value)  day,required TResult Function( BridgeCostGroupKey_Unattributed value)  unattributed,}){
final _that = this;
switch (_that) {
case BridgeCostGroupKey_Agent():
return agent(_that);case BridgeCostGroupKey_Account():
return account(_that);case BridgeCostGroupKey_Model():
return model(_that);case BridgeCostGroupKey_Purpose():
return purpose(_that);case BridgeCostGroupKey_Day():
return day(_that);case BridgeCostGroupKey_Unattributed():
return unattributed(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeCostGroupKey_Agent value)?  agent,TResult? Function( BridgeCostGroupKey_Account value)?  account,TResult? Function( BridgeCostGroupKey_Model value)?  model,TResult? Function( BridgeCostGroupKey_Purpose value)?  purpose,TResult? Function( BridgeCostGroupKey_Day value)?  day,TResult? Function( BridgeCostGroupKey_Unattributed value)?  unattributed,}){
final _that = this;
switch (_that) {
case BridgeCostGroupKey_Agent() when agent != null:
return agent(_that);case BridgeCostGroupKey_Account() when account != null:
return account(_that);case BridgeCostGroupKey_Model() when model != null:
return model(_that);case BridgeCostGroupKey_Purpose() when purpose != null:
return purpose(_that);case BridgeCostGroupKey_Day() when day != null:
return day(_that);case BridgeCostGroupKey_Unattributed() when unattributed != null:
return unattributed(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeAgentKey agent)?  agent,TResult Function( String accountId)?  account,TResult Function( String modelId)?  model,TResult Function( String purpose)?  purpose,TResult Function( PlatformInt64 utcDay)?  day,TResult Function()?  unattributed,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeCostGroupKey_Agent() when agent != null:
return agent(_that.agent);case BridgeCostGroupKey_Account() when account != null:
return account(_that.accountId);case BridgeCostGroupKey_Model() when model != null:
return model(_that.modelId);case BridgeCostGroupKey_Purpose() when purpose != null:
return purpose(_that.purpose);case BridgeCostGroupKey_Day() when day != null:
return day(_that.utcDay);case BridgeCostGroupKey_Unattributed() when unattributed != null:
return unattributed();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeAgentKey agent)  agent,required TResult Function( String accountId)  account,required TResult Function( String modelId)  model,required TResult Function( String purpose)  purpose,required TResult Function( PlatformInt64 utcDay)  day,required TResult Function()  unattributed,}) {final _that = this;
switch (_that) {
case BridgeCostGroupKey_Agent():
return agent(_that.agent);case BridgeCostGroupKey_Account():
return account(_that.accountId);case BridgeCostGroupKey_Model():
return model(_that.modelId);case BridgeCostGroupKey_Purpose():
return purpose(_that.purpose);case BridgeCostGroupKey_Day():
return day(_that.utcDay);case BridgeCostGroupKey_Unattributed():
return unattributed();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeAgentKey agent)?  agent,TResult? Function( String accountId)?  account,TResult? Function( String modelId)?  model,TResult? Function( String purpose)?  purpose,TResult? Function( PlatformInt64 utcDay)?  day,TResult? Function()?  unattributed,}) {final _that = this;
switch (_that) {
case BridgeCostGroupKey_Agent() when agent != null:
return agent(_that.agent);case BridgeCostGroupKey_Account() when account != null:
return account(_that.accountId);case BridgeCostGroupKey_Model() when model != null:
return model(_that.modelId);case BridgeCostGroupKey_Purpose() when purpose != null:
return purpose(_that.purpose);case BridgeCostGroupKey_Day() when day != null:
return day(_that.utcDay);case BridgeCostGroupKey_Unattributed() when unattributed != null:
return unattributed();case _:
  return null;

}
}

}

/// @nodoc


class BridgeCostGroupKey_Agent extends BridgeCostGroupKey {
  const BridgeCostGroupKey_Agent({required this.agent}): super._();


 final  BridgeAgentKey agent;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostGroupKey_AgentCopyWith<BridgeCostGroupKey_Agent> get copyWith => _$BridgeCostGroupKey_AgentCopyWithImpl<BridgeCostGroupKey_Agent>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostGroupKey_Agent&&(identical(other.agent, agent) || other.agent == agent));
}


@override
int get hashCode {
    return Object.hash(runtimeType,agent);
}

@override
String toString() {
    return 'BridgeCostGroupKey.agent(agent: $agent)';
}


}

/// @nodoc
abstract mixin class $BridgeCostGroupKey_AgentCopyWith<$Res> implements $BridgeCostGroupKeyCopyWith<$Res> {
  factory $BridgeCostGroupKey_AgentCopyWith(BridgeCostGroupKey_Agent value, $Res Function(BridgeCostGroupKey_Agent) _then) = _$BridgeCostGroupKey_AgentCopyWithImpl;
@useResult
$Res call({
 BridgeAgentKey agent
});




}
/// @nodoc
class _$BridgeCostGroupKey_AgentCopyWithImpl<$Res>
    implements $BridgeCostGroupKey_AgentCopyWith<$Res> {
  _$BridgeCostGroupKey_AgentCopyWithImpl(this._self, this._then);

  final BridgeCostGroupKey_Agent _self;
  final $Res Function(BridgeCostGroupKey_Agent) _then;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? agent = null,}) {
  return _then(BridgeCostGroupKey_Agent(
agent: null == agent ? _self.agent : agent // ignore: cast_nullable_to_non_nullable
as BridgeAgentKey,
  ));
}


}

/// @nodoc


class BridgeCostGroupKey_Account extends BridgeCostGroupKey {
  const BridgeCostGroupKey_Account({required this.accountId}): super._();


 final  String accountId;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostGroupKey_AccountCopyWith<BridgeCostGroupKey_Account> get copyWith => _$BridgeCostGroupKey_AccountCopyWithImpl<BridgeCostGroupKey_Account>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostGroupKey_Account&&(identical(other.accountId, accountId) || other.accountId == accountId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,accountId);
}

@override
String toString() {
    return 'BridgeCostGroupKey.account(accountId: $accountId)';
}


}

/// @nodoc
abstract mixin class $BridgeCostGroupKey_AccountCopyWith<$Res> implements $BridgeCostGroupKeyCopyWith<$Res> {
  factory $BridgeCostGroupKey_AccountCopyWith(BridgeCostGroupKey_Account value, $Res Function(BridgeCostGroupKey_Account) _then) = _$BridgeCostGroupKey_AccountCopyWithImpl;
@useResult
$Res call({
 String accountId
});




}
/// @nodoc
class _$BridgeCostGroupKey_AccountCopyWithImpl<$Res>
    implements $BridgeCostGroupKey_AccountCopyWith<$Res> {
  _$BridgeCostGroupKey_AccountCopyWithImpl(this._self, this._then);

  final BridgeCostGroupKey_Account _self;
  final $Res Function(BridgeCostGroupKey_Account) _then;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? accountId = null,}) {
  return _then(BridgeCostGroupKey_Account(
accountId: null == accountId ? _self.accountId : accountId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeCostGroupKey_Model extends BridgeCostGroupKey {
  const BridgeCostGroupKey_Model({required this.modelId}): super._();


 final  String modelId;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostGroupKey_ModelCopyWith<BridgeCostGroupKey_Model> get copyWith => _$BridgeCostGroupKey_ModelCopyWithImpl<BridgeCostGroupKey_Model>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostGroupKey_Model&&(identical(other.modelId, modelId) || other.modelId == modelId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,modelId);
}

@override
String toString() {
    return 'BridgeCostGroupKey.model(modelId: $modelId)';
}


}

/// @nodoc
abstract mixin class $BridgeCostGroupKey_ModelCopyWith<$Res> implements $BridgeCostGroupKeyCopyWith<$Res> {
  factory $BridgeCostGroupKey_ModelCopyWith(BridgeCostGroupKey_Model value, $Res Function(BridgeCostGroupKey_Model) _then) = _$BridgeCostGroupKey_ModelCopyWithImpl;
@useResult
$Res call({
 String modelId
});




}
/// @nodoc
class _$BridgeCostGroupKey_ModelCopyWithImpl<$Res>
    implements $BridgeCostGroupKey_ModelCopyWith<$Res> {
  _$BridgeCostGroupKey_ModelCopyWithImpl(this._self, this._then);

  final BridgeCostGroupKey_Model _self;
  final $Res Function(BridgeCostGroupKey_Model) _then;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? modelId = null,}) {
  return _then(BridgeCostGroupKey_Model(
modelId: null == modelId ? _self.modelId : modelId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeCostGroupKey_Purpose extends BridgeCostGroupKey {
  const BridgeCostGroupKey_Purpose({required this.purpose}): super._();


 final  String purpose;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostGroupKey_PurposeCopyWith<BridgeCostGroupKey_Purpose> get copyWith => _$BridgeCostGroupKey_PurposeCopyWithImpl<BridgeCostGroupKey_Purpose>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostGroupKey_Purpose&&(identical(other.purpose, purpose) || other.purpose == purpose));
}


@override
int get hashCode {
    return Object.hash(runtimeType,purpose);
}

@override
String toString() {
    return 'BridgeCostGroupKey.purpose(purpose: $purpose)';
}


}

/// @nodoc
abstract mixin class $BridgeCostGroupKey_PurposeCopyWith<$Res> implements $BridgeCostGroupKeyCopyWith<$Res> {
  factory $BridgeCostGroupKey_PurposeCopyWith(BridgeCostGroupKey_Purpose value, $Res Function(BridgeCostGroupKey_Purpose) _then) = _$BridgeCostGroupKey_PurposeCopyWithImpl;
@useResult
$Res call({
 String purpose
});




}
/// @nodoc
class _$BridgeCostGroupKey_PurposeCopyWithImpl<$Res>
    implements $BridgeCostGroupKey_PurposeCopyWith<$Res> {
  _$BridgeCostGroupKey_PurposeCopyWithImpl(this._self, this._then);

  final BridgeCostGroupKey_Purpose _self;
  final $Res Function(BridgeCostGroupKey_Purpose) _then;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? purpose = null,}) {
  return _then(BridgeCostGroupKey_Purpose(
purpose: null == purpose ? _self.purpose : purpose // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeCostGroupKey_Day extends BridgeCostGroupKey {
  const BridgeCostGroupKey_Day({required this.utcDay}): super._();


 final  PlatformInt64 utcDay;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostGroupKey_DayCopyWith<BridgeCostGroupKey_Day> get copyWith => _$BridgeCostGroupKey_DayCopyWithImpl<BridgeCostGroupKey_Day>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostGroupKey_Day&&(identical(other.utcDay, utcDay) || other.utcDay == utcDay));
}


@override
int get hashCode {
    return Object.hash(runtimeType,utcDay);
}

@override
String toString() {
    return 'BridgeCostGroupKey.day(utcDay: $utcDay)';
}


}

/// @nodoc
abstract mixin class $BridgeCostGroupKey_DayCopyWith<$Res> implements $BridgeCostGroupKeyCopyWith<$Res> {
  factory $BridgeCostGroupKey_DayCopyWith(BridgeCostGroupKey_Day value, $Res Function(BridgeCostGroupKey_Day) _then) = _$BridgeCostGroupKey_DayCopyWithImpl;
@useResult
$Res call({
 PlatformInt64 utcDay
});




}
/// @nodoc
class _$BridgeCostGroupKey_DayCopyWithImpl<$Res>
    implements $BridgeCostGroupKey_DayCopyWith<$Res> {
  _$BridgeCostGroupKey_DayCopyWithImpl(this._self, this._then);

  final BridgeCostGroupKey_Day _self;
  final $Res Function(BridgeCostGroupKey_Day) _then;

/// Create a copy of BridgeCostGroupKey
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? utcDay = null,}) {
  return _then(BridgeCostGroupKey_Day(
utcDay: null == utcDay ? _self.utcDay : utcDay // ignore: cast_nullable_to_non_nullable
as PlatformInt64,
  ));
}


}

/// @nodoc


class BridgeCostGroupKey_Unattributed extends BridgeCostGroupKey {
  const BridgeCostGroupKey_Unattributed(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostGroupKey_Unattributed);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeCostGroupKey.unattributed()';
}


}




/// @nodoc
mixin _$BridgeCostValue {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostValue);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeCostValue()';
}


}

/// @nodoc
class $BridgeCostValueCopyWith<$Res>  {
$BridgeCostValueCopyWith(BridgeCostValue _, $Res Function(BridgeCostValue) __);
}


/// Adds pattern-matching-related methods to [BridgeCostValue].
extension BridgeCostValuePatterns on BridgeCostValue {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeCostValue_Known value)?  known,TResult Function( BridgeCostValue_Zero value)?  zero,TResult Function( BridgeCostValue_Unknown value)?  unknown,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeCostValue_Known() when known != null:
return known(_that);case BridgeCostValue_Zero() when zero != null:
return zero(_that);case BridgeCostValue_Unknown() when unknown != null:
return unknown(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeCostValue_Known value)  known,required TResult Function( BridgeCostValue_Zero value)  zero,required TResult Function( BridgeCostValue_Unknown value)  unknown,}){
final _that = this;
switch (_that) {
case BridgeCostValue_Known():
return known(_that);case BridgeCostValue_Zero():
return zero(_that);case BridgeCostValue_Unknown():
return unknown(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeCostValue_Known value)?  known,TResult? Function( BridgeCostValue_Zero value)?  zero,TResult? Function( BridgeCostValue_Unknown value)?  unknown,}){
final _that = this;
switch (_that) {
case BridgeCostValue_Known() when known != null:
return known(_that);case BridgeCostValue_Zero() when zero != null:
return zero(_that);case BridgeCostValue_Unknown() when unknown != null:
return unknown(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeMoney amount,  BridgeCostEvidence evidence)?  known,TResult Function( String? currency,  BridgeZeroCostReason reason,  BridgeCostEvidence evidence)?  zero,TResult Function( BridgeCostUnknownReason reason)?  unknown,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeCostValue_Known() when known != null:
return known(_that.amount,_that.evidence);case BridgeCostValue_Zero() when zero != null:
return zero(_that.currency,_that.reason,_that.evidence);case BridgeCostValue_Unknown() when unknown != null:
return unknown(_that.reason);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeMoney amount,  BridgeCostEvidence evidence)  known,required TResult Function( String? currency,  BridgeZeroCostReason reason,  BridgeCostEvidence evidence)  zero,required TResult Function( BridgeCostUnknownReason reason)  unknown,}) {final _that = this;
switch (_that) {
case BridgeCostValue_Known():
return known(_that.amount,_that.evidence);case BridgeCostValue_Zero():
return zero(_that.currency,_that.reason,_that.evidence);case BridgeCostValue_Unknown():
return unknown(_that.reason);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeMoney amount,  BridgeCostEvidence evidence)?  known,TResult? Function( String? currency,  BridgeZeroCostReason reason,  BridgeCostEvidence evidence)?  zero,TResult? Function( BridgeCostUnknownReason reason)?  unknown,}) {final _that = this;
switch (_that) {
case BridgeCostValue_Known() when known != null:
return known(_that.amount,_that.evidence);case BridgeCostValue_Zero() when zero != null:
return zero(_that.currency,_that.reason,_that.evidence);case BridgeCostValue_Unknown() when unknown != null:
return unknown(_that.reason);case _:
  return null;

}
}

}

/// @nodoc


class BridgeCostValue_Known extends BridgeCostValue {
  const BridgeCostValue_Known({required this.amount, required this.evidence}): super._();


 final  BridgeMoney amount;
 final  BridgeCostEvidence evidence;

/// Create a copy of BridgeCostValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostValue_KnownCopyWith<BridgeCostValue_Known> get copyWith => _$BridgeCostValue_KnownCopyWithImpl<BridgeCostValue_Known>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostValue_Known&&(identical(other.amount, amount) || other.amount == amount)&&(identical(other.evidence, evidence) || other.evidence == evidence));
}


@override
int get hashCode {
    return Object.hash(runtimeType,amount,evidence);
}

@override
String toString() {
    return 'BridgeCostValue.known(amount: $amount, evidence: $evidence)';
}


}

/// @nodoc
abstract mixin class $BridgeCostValue_KnownCopyWith<$Res> implements $BridgeCostValueCopyWith<$Res> {
  factory $BridgeCostValue_KnownCopyWith(BridgeCostValue_Known value, $Res Function(BridgeCostValue_Known) _then) = _$BridgeCostValue_KnownCopyWithImpl;
@useResult
$Res call({
 BridgeMoney amount, BridgeCostEvidence evidence
});




}
/// @nodoc
class _$BridgeCostValue_KnownCopyWithImpl<$Res>
    implements $BridgeCostValue_KnownCopyWith<$Res> {
  _$BridgeCostValue_KnownCopyWithImpl(this._self, this._then);

  final BridgeCostValue_Known _self;
  final $Res Function(BridgeCostValue_Known) _then;

/// Create a copy of BridgeCostValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? amount = null,Object? evidence = null,}) {
  return _then(BridgeCostValue_Known(
amount: null == amount ? _self.amount : amount // ignore: cast_nullable_to_non_nullable
as BridgeMoney,evidence: null == evidence ? _self.evidence : evidence // ignore: cast_nullable_to_non_nullable
as BridgeCostEvidence,
  ));
}


}

/// @nodoc


class BridgeCostValue_Zero extends BridgeCostValue {
  const BridgeCostValue_Zero({this.currency, required this.reason, required this.evidence}): super._();


 final  String? currency;
 final  BridgeZeroCostReason reason;
 final  BridgeCostEvidence evidence;

/// Create a copy of BridgeCostValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostValue_ZeroCopyWith<BridgeCostValue_Zero> get copyWith => _$BridgeCostValue_ZeroCopyWithImpl<BridgeCostValue_Zero>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostValue_Zero&&(identical(other.currency, currency) || other.currency == currency)&&(identical(other.reason, reason) || other.reason == reason)&&(identical(other.evidence, evidence) || other.evidence == evidence));
}


@override
int get hashCode {
    return Object.hash(runtimeType,currency,reason,evidence);
}

@override
String toString() {
    return 'BridgeCostValue.zero(currency: $currency, reason: $reason, evidence: $evidence)';
}


}

/// @nodoc
abstract mixin class $BridgeCostValue_ZeroCopyWith<$Res> implements $BridgeCostValueCopyWith<$Res> {
  factory $BridgeCostValue_ZeroCopyWith(BridgeCostValue_Zero value, $Res Function(BridgeCostValue_Zero) _then) = _$BridgeCostValue_ZeroCopyWithImpl;
@useResult
$Res call({
 String? currency, BridgeZeroCostReason reason, BridgeCostEvidence evidence
});




}
/// @nodoc
class _$BridgeCostValue_ZeroCopyWithImpl<$Res>
    implements $BridgeCostValue_ZeroCopyWith<$Res> {
  _$BridgeCostValue_ZeroCopyWithImpl(this._self, this._then);

  final BridgeCostValue_Zero _self;
  final $Res Function(BridgeCostValue_Zero) _then;

/// Create a copy of BridgeCostValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? currency = freezed,Object? reason = null,Object? evidence = null,}) {
  return _then(BridgeCostValue_Zero(
currency: freezed == currency ? _self.currency : currency // ignore: cast_nullable_to_non_nullable
as String?,reason: null == reason ? _self.reason : reason // ignore: cast_nullable_to_non_nullable
as BridgeZeroCostReason,evidence: null == evidence ? _self.evidence : evidence // ignore: cast_nullable_to_non_nullable
as BridgeCostEvidence,
  ));
}


}

/// @nodoc


class BridgeCostValue_Unknown extends BridgeCostValue {
  const BridgeCostValue_Unknown({required this.reason}): super._();


 final  BridgeCostUnknownReason reason;

/// Create a copy of BridgeCostValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostValue_UnknownCopyWith<BridgeCostValue_Unknown> get copyWith => _$BridgeCostValue_UnknownCopyWithImpl<BridgeCostValue_Unknown>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostValue_Unknown&&(identical(other.reason, reason) || other.reason == reason));
}


@override
int get hashCode {
    return Object.hash(runtimeType,reason);
}

@override
String toString() {
    return 'BridgeCostValue.unknown(reason: $reason)';
}


}

/// @nodoc
abstract mixin class $BridgeCostValue_UnknownCopyWith<$Res> implements $BridgeCostValueCopyWith<$Res> {
  factory $BridgeCostValue_UnknownCopyWith(BridgeCostValue_Unknown value, $Res Function(BridgeCostValue_Unknown) _then) = _$BridgeCostValue_UnknownCopyWithImpl;
@useResult
$Res call({
 BridgeCostUnknownReason reason
});




}
/// @nodoc
class _$BridgeCostValue_UnknownCopyWithImpl<$Res>
    implements $BridgeCostValue_UnknownCopyWith<$Res> {
  _$BridgeCostValue_UnknownCopyWithImpl(this._self, this._then);

  final BridgeCostValue_Unknown _self;
  final $Res Function(BridgeCostValue_Unknown) _then;

/// Create a copy of BridgeCostValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? reason = null,}) {
  return _then(BridgeCostValue_Unknown(
reason: null == reason ? _self.reason : reason // ignore: cast_nullable_to_non_nullable
as BridgeCostUnknownReason,
  ));
}


}

// dart format on
