// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'costs.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeCostScope {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostScope);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeCostScope()';
}


}

/// @nodoc
class $BridgeCostScopeCopyWith<$Res>  {
$BridgeCostScopeCopyWith(BridgeCostScope _, $Res Function(BridgeCostScope) __);
}


/// Adds pattern-matching-related methods to [BridgeCostScope].
extension BridgeCostScopePatterns on BridgeCostScope {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeCostScope_Global value)?  global,TResult Function( BridgeCostScope_Session value)?  session,TResult Function( BridgeCostScope_Agent value)?  agent,TResult Function( BridgeCostScope_Account value)?  account,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeCostScope_Global() when global != null:
return global(_that);case BridgeCostScope_Session() when session != null:
return session(_that);case BridgeCostScope_Agent() when agent != null:
return agent(_that);case BridgeCostScope_Account() when account != null:
return account(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeCostScope_Global value)  global,required TResult Function( BridgeCostScope_Session value)  session,required TResult Function( BridgeCostScope_Agent value)  agent,required TResult Function( BridgeCostScope_Account value)  account,}){
final _that = this;
switch (_that) {
case BridgeCostScope_Global():
return global(_that);case BridgeCostScope_Session():
return session(_that);case BridgeCostScope_Agent():
return agent(_that);case BridgeCostScope_Account():
return account(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeCostScope_Global value)?  global,TResult? Function( BridgeCostScope_Session value)?  session,TResult? Function( BridgeCostScope_Agent value)?  agent,TResult? Function( BridgeCostScope_Account value)?  account,}){
final _that = this;
switch (_that) {
case BridgeCostScope_Global() when global != null:
return global(_that);case BridgeCostScope_Session() when session != null:
return session(_that);case BridgeCostScope_Agent() when agent != null:
return agent(_that);case BridgeCostScope_Account() when account != null:
return account(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  global,TResult Function( String sessionId)?  session,TResult Function( BridgeAgentKey agent)?  agent,TResult Function( String accountId)?  account,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeCostScope_Global() when global != null:
return global();case BridgeCostScope_Session() when session != null:
return session(_that.sessionId);case BridgeCostScope_Agent() when agent != null:
return agent(_that.agent);case BridgeCostScope_Account() when account != null:
return account(_that.accountId);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  global,required TResult Function( String sessionId)  session,required TResult Function( BridgeAgentKey agent)  agent,required TResult Function( String accountId)  account,}) {final _that = this;
switch (_that) {
case BridgeCostScope_Global():
return global();case BridgeCostScope_Session():
return session(_that.sessionId);case BridgeCostScope_Agent():
return agent(_that.agent);case BridgeCostScope_Account():
return account(_that.accountId);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  global,TResult? Function( String sessionId)?  session,TResult? Function( BridgeAgentKey agent)?  agent,TResult? Function( String accountId)?  account,}) {final _that = this;
switch (_that) {
case BridgeCostScope_Global() when global != null:
return global();case BridgeCostScope_Session() when session != null:
return session(_that.sessionId);case BridgeCostScope_Agent() when agent != null:
return agent(_that.agent);case BridgeCostScope_Account() when account != null:
return account(_that.accountId);case _:
  return null;

}
}

}

/// @nodoc


class BridgeCostScope_Global extends BridgeCostScope {
  const BridgeCostScope_Global(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostScope_Global);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeCostScope.global()';
}


}




/// @nodoc


class BridgeCostScope_Session extends BridgeCostScope {
  const BridgeCostScope_Session({required this.sessionId}): super._();


 final  String sessionId;

/// Create a copy of BridgeCostScope
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostScope_SessionCopyWith<BridgeCostScope_Session> get copyWith => _$BridgeCostScope_SessionCopyWithImpl<BridgeCostScope_Session>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostScope_Session&&(identical(other.sessionId, sessionId) || other.sessionId == sessionId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,sessionId);
}

@override
String toString() {
    return 'BridgeCostScope.session(sessionId: $sessionId)';
}


}

/// @nodoc
abstract mixin class $BridgeCostScope_SessionCopyWith<$Res> implements $BridgeCostScopeCopyWith<$Res> {
  factory $BridgeCostScope_SessionCopyWith(BridgeCostScope_Session value, $Res Function(BridgeCostScope_Session) _then) = _$BridgeCostScope_SessionCopyWithImpl;
@useResult
$Res call({
 String sessionId
});




}
/// @nodoc
class _$BridgeCostScope_SessionCopyWithImpl<$Res>
    implements $BridgeCostScope_SessionCopyWith<$Res> {
  _$BridgeCostScope_SessionCopyWithImpl(this._self, this._then);

  final BridgeCostScope_Session _self;
  final $Res Function(BridgeCostScope_Session) _then;

/// Create a copy of BridgeCostScope
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? sessionId = null,}) {
  return _then(BridgeCostScope_Session(
sessionId: null == sessionId ? _self.sessionId : sessionId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeCostScope_Agent extends BridgeCostScope {
  const BridgeCostScope_Agent({required this.agent}): super._();


 final  BridgeAgentKey agent;

/// Create a copy of BridgeCostScope
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostScope_AgentCopyWith<BridgeCostScope_Agent> get copyWith => _$BridgeCostScope_AgentCopyWithImpl<BridgeCostScope_Agent>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostScope_Agent&&(identical(other.agent, agent) || other.agent == agent));
}


@override
int get hashCode {
    return Object.hash(runtimeType,agent);
}

@override
String toString() {
    return 'BridgeCostScope.agent(agent: $agent)';
}


}

/// @nodoc
abstract mixin class $BridgeCostScope_AgentCopyWith<$Res> implements $BridgeCostScopeCopyWith<$Res> {
  factory $BridgeCostScope_AgentCopyWith(BridgeCostScope_Agent value, $Res Function(BridgeCostScope_Agent) _then) = _$BridgeCostScope_AgentCopyWithImpl;
@useResult
$Res call({
 BridgeAgentKey agent
});




}
/// @nodoc
class _$BridgeCostScope_AgentCopyWithImpl<$Res>
    implements $BridgeCostScope_AgentCopyWith<$Res> {
  _$BridgeCostScope_AgentCopyWithImpl(this._self, this._then);

  final BridgeCostScope_Agent _self;
  final $Res Function(BridgeCostScope_Agent) _then;

/// Create a copy of BridgeCostScope
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? agent = null,}) {
  return _then(BridgeCostScope_Agent(
agent: null == agent ? _self.agent : agent // ignore: cast_nullable_to_non_nullable
as BridgeAgentKey,
  ));
}


}

/// @nodoc


class BridgeCostScope_Account extends BridgeCostScope {
  const BridgeCostScope_Account({required this.accountId}): super._();


 final  String accountId;

/// Create a copy of BridgeCostScope
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeCostScope_AccountCopyWith<BridgeCostScope_Account> get copyWith => _$BridgeCostScope_AccountCopyWithImpl<BridgeCostScope_Account>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeCostScope_Account&&(identical(other.accountId, accountId) || other.accountId == accountId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,accountId);
}

@override
String toString() {
    return 'BridgeCostScope.account(accountId: $accountId)';
}


}

/// @nodoc
abstract mixin class $BridgeCostScope_AccountCopyWith<$Res> implements $BridgeCostScopeCopyWith<$Res> {
  factory $BridgeCostScope_AccountCopyWith(BridgeCostScope_Account value, $Res Function(BridgeCostScope_Account) _then) = _$BridgeCostScope_AccountCopyWithImpl;
@useResult
$Res call({
 String accountId
});




}
/// @nodoc
class _$BridgeCostScope_AccountCopyWithImpl<$Res>
    implements $BridgeCostScope_AccountCopyWith<$Res> {
  _$BridgeCostScope_AccountCopyWithImpl(this._self, this._then);

  final BridgeCostScope_Account _self;
  final $Res Function(BridgeCostScope_Account) _then;

/// Create a copy of BridgeCostScope
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? accountId = null,}) {
  return _then(BridgeCostScope_Account(
accountId: null == accountId ? _self.accountId : accountId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

// dart format on
