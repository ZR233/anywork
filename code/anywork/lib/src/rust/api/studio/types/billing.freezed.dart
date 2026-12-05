// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'billing.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeAccountTariff {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAccountTariff);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAccountTariff()';
}


}

/// @nodoc
class $BridgeAccountTariffCopyWith<$Res>  {
$BridgeAccountTariffCopyWith(BridgeAccountTariff _, $Res Function(BridgeAccountTariff) __);
}


/// Adds pattern-matching-related methods to [BridgeAccountTariff].
extension BridgeAccountTariffPatterns on BridgeAccountTariff {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeAccountTariff_Standard value)?  standard,TResult Function( BridgeAccountTariff_Custom value)?  custom,TResult Function( BridgeAccountTariff_Unknown value)?  unknown,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeAccountTariff_Standard() when standard != null:
return standard(_that);case BridgeAccountTariff_Custom() when custom != null:
return custom(_that);case BridgeAccountTariff_Unknown() when unknown != null:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeAccountTariff_Standard value)  standard,required TResult Function( BridgeAccountTariff_Custom value)  custom,required TResult Function( BridgeAccountTariff_Unknown value)  unknown,}){
final _that = this;
switch (_that) {
case BridgeAccountTariff_Standard():
return standard(_that);case BridgeAccountTariff_Custom():
return custom(_that);case BridgeAccountTariff_Unknown():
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeAccountTariff_Standard value)?  standard,TResult? Function( BridgeAccountTariff_Custom value)?  custom,TResult? Function( BridgeAccountTariff_Unknown value)?  unknown,}){
final _that = this;
switch (_that) {
case BridgeAccountTariff_Standard() when standard != null:
return standard(_that);case BridgeAccountTariff_Custom() when custom != null:
return custom(_that);case BridgeAccountTariff_Unknown() when unknown != null:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  standard,TResult Function( BridgeAccountTariffDefinition field0)?  custom,TResult Function()?  unknown,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeAccountTariff_Standard() when standard != null:
return standard();case BridgeAccountTariff_Custom() when custom != null:
return custom(_that.field0);case BridgeAccountTariff_Unknown() when unknown != null:
return unknown();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  standard,required TResult Function( BridgeAccountTariffDefinition field0)  custom,required TResult Function()  unknown,}) {final _that = this;
switch (_that) {
case BridgeAccountTariff_Standard():
return standard();case BridgeAccountTariff_Custom():
return custom(_that.field0);case BridgeAccountTariff_Unknown():
return unknown();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  standard,TResult? Function( BridgeAccountTariffDefinition field0)?  custom,TResult? Function()?  unknown,}) {final _that = this;
switch (_that) {
case BridgeAccountTariff_Standard() when standard != null:
return standard();case BridgeAccountTariff_Custom() when custom != null:
return custom(_that.field0);case BridgeAccountTariff_Unknown() when unknown != null:
return unknown();case _:
  return null;

}
}

}

/// @nodoc


class BridgeAccountTariff_Standard extends BridgeAccountTariff {
  const BridgeAccountTariff_Standard(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAccountTariff_Standard);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAccountTariff.standard()';
}


}




/// @nodoc


class BridgeAccountTariff_Custom extends BridgeAccountTariff {
  const BridgeAccountTariff_Custom(this.field0): super._();


 final  BridgeAccountTariffDefinition field0;

/// Create a copy of BridgeAccountTariff
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAccountTariff_CustomCopyWith<BridgeAccountTariff_Custom> get copyWith => _$BridgeAccountTariff_CustomCopyWithImpl<BridgeAccountTariff_Custom>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAccountTariff_Custom&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeAccountTariff.custom(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeAccountTariff_CustomCopyWith<$Res> implements $BridgeAccountTariffCopyWith<$Res> {
  factory $BridgeAccountTariff_CustomCopyWith(BridgeAccountTariff_Custom value, $Res Function(BridgeAccountTariff_Custom) _then) = _$BridgeAccountTariff_CustomCopyWithImpl;
@useResult
$Res call({
 BridgeAccountTariffDefinition field0
});




}
/// @nodoc
class _$BridgeAccountTariff_CustomCopyWithImpl<$Res>
    implements $BridgeAccountTariff_CustomCopyWith<$Res> {
  _$BridgeAccountTariff_CustomCopyWithImpl(this._self, this._then);

  final BridgeAccountTariff_Custom _self;
  final $Res Function(BridgeAccountTariff_Custom) _then;

/// Create a copy of BridgeAccountTariff
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeAccountTariff_Custom(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAccountTariffDefinition,
  ));
}


}

/// @nodoc


class BridgeAccountTariff_Unknown extends BridgeAccountTariff {
  const BridgeAccountTariff_Unknown(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAccountTariff_Unknown);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAccountTariff.unknown()';
}


}




/// @nodoc
mixin _$BridgeAcpBillingPolicyUpdate {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpBillingPolicyUpdate);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAcpBillingPolicyUpdate()';
}


}

/// @nodoc
class $BridgeAcpBillingPolicyUpdateCopyWith<$Res>  {
$BridgeAcpBillingPolicyUpdateCopyWith(BridgeAcpBillingPolicyUpdate _, $Res Function(BridgeAcpBillingPolicyUpdate) __);
}


/// Adds pattern-matching-related methods to [BridgeAcpBillingPolicyUpdate].
extension BridgeAcpBillingPolicyUpdatePatterns on BridgeAcpBillingPolicyUpdate {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeAcpBillingPolicyUpdate_Clear value)?  clear,TResult Function( BridgeAcpBillingPolicyUpdate_Set value)?  set_,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeAcpBillingPolicyUpdate_Clear() when clear != null:
return clear(_that);case BridgeAcpBillingPolicyUpdate_Set() when set_ != null:
return set_(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeAcpBillingPolicyUpdate_Clear value)  clear,required TResult Function( BridgeAcpBillingPolicyUpdate_Set value)  set_,}){
final _that = this;
switch (_that) {
case BridgeAcpBillingPolicyUpdate_Clear():
return clear(_that);case BridgeAcpBillingPolicyUpdate_Set():
return set_(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeAcpBillingPolicyUpdate_Clear value)?  clear,TResult? Function( BridgeAcpBillingPolicyUpdate_Set value)?  set_,}){
final _that = this;
switch (_that) {
case BridgeAcpBillingPolicyUpdate_Clear() when clear != null:
return clear(_that);case BridgeAcpBillingPolicyUpdate_Set() when set_ != null:
return set_(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  clear,TResult Function( BridgeBillingPolicy policy)?  set_,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeAcpBillingPolicyUpdate_Clear() when clear != null:
return clear();case BridgeAcpBillingPolicyUpdate_Set() when set_ != null:
return set_(_that.policy);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  clear,required TResult Function( BridgeBillingPolicy policy)  set_,}) {final _that = this;
switch (_that) {
case BridgeAcpBillingPolicyUpdate_Clear():
return clear();case BridgeAcpBillingPolicyUpdate_Set():
return set_(_that.policy);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  clear,TResult? Function( BridgeBillingPolicy policy)?  set_,}) {final _that = this;
switch (_that) {
case BridgeAcpBillingPolicyUpdate_Clear() when clear != null:
return clear();case BridgeAcpBillingPolicyUpdate_Set() when set_ != null:
return set_(_that.policy);case _:
  return null;

}
}

}

/// @nodoc


class BridgeAcpBillingPolicyUpdate_Clear extends BridgeAcpBillingPolicyUpdate {
  const BridgeAcpBillingPolicyUpdate_Clear(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpBillingPolicyUpdate_Clear);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAcpBillingPolicyUpdate.clear()';
}


}




/// @nodoc


class BridgeAcpBillingPolicyUpdate_Set extends BridgeAcpBillingPolicyUpdate {
  const BridgeAcpBillingPolicyUpdate_Set({required this.policy}): super._();


 final  BridgeBillingPolicy policy;

/// Create a copy of BridgeAcpBillingPolicyUpdate
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAcpBillingPolicyUpdate_SetCopyWith<BridgeAcpBillingPolicyUpdate_Set> get copyWith => _$BridgeAcpBillingPolicyUpdate_SetCopyWithImpl<BridgeAcpBillingPolicyUpdate_Set>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAcpBillingPolicyUpdate_Set&&(identical(other.policy, policy) || other.policy == policy));
}


@override
int get hashCode {
    return Object.hash(runtimeType,policy);
}

@override
String toString() {
    return 'BridgeAcpBillingPolicyUpdate.set_(policy: $policy)';
}


}

/// @nodoc
abstract mixin class $BridgeAcpBillingPolicyUpdate_SetCopyWith<$Res> implements $BridgeAcpBillingPolicyUpdateCopyWith<$Res> {
  factory $BridgeAcpBillingPolicyUpdate_SetCopyWith(BridgeAcpBillingPolicyUpdate_Set value, $Res Function(BridgeAcpBillingPolicyUpdate_Set) _then) = _$BridgeAcpBillingPolicyUpdate_SetCopyWithImpl;
@useResult
$Res call({
 BridgeBillingPolicy policy
});


$BridgeBillingPolicyCopyWith<$Res> get policy;

}
/// @nodoc
class _$BridgeAcpBillingPolicyUpdate_SetCopyWithImpl<$Res>
    implements $BridgeAcpBillingPolicyUpdate_SetCopyWith<$Res> {
  _$BridgeAcpBillingPolicyUpdate_SetCopyWithImpl(this._self, this._then);

  final BridgeAcpBillingPolicyUpdate_Set _self;
  final $Res Function(BridgeAcpBillingPolicyUpdate_Set) _then;

/// Create a copy of BridgeAcpBillingPolicyUpdate
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? policy = null,}) {
  return _then(BridgeAcpBillingPolicyUpdate_Set(
policy: null == policy ? _self.policy : policy // ignore: cast_nullable_to_non_nullable
as BridgeBillingPolicy,
  ));
}

/// Create a copy of BridgeAcpBillingPolicyUpdate
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeBillingPolicyCopyWith<$Res> get policy {

  return $BridgeBillingPolicyCopyWith<$Res>(_self.policy, (value) {
    return _then(_self.copyWith(policy: value));
  });
}
}

/// @nodoc
mixin _$BridgeBillingPolicy {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeBillingPolicy);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeBillingPolicy()';
}


}

/// @nodoc
class $BridgeBillingPolicyCopyWith<$Res>  {
$BridgeBillingPolicyCopyWith(BridgeBillingPolicy _, $Res Function(BridgeBillingPolicy) __);
}


/// Adds pattern-matching-related methods to [BridgeBillingPolicy].
extension BridgeBillingPolicyPatterns on BridgeBillingPolicy {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeBillingPolicy_Metered value)?  metered,TResult Function( BridgeBillingPolicy_Subscription value)?  subscription,TResult Function( BridgeBillingPolicy_NoCharge value)?  noCharge,TResult Function( BridgeBillingPolicy_Unknown value)?  unknown,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeBillingPolicy_Metered() when metered != null:
return metered(_that);case BridgeBillingPolicy_Subscription() when subscription != null:
return subscription(_that);case BridgeBillingPolicy_NoCharge() when noCharge != null:
return noCharge(_that);case BridgeBillingPolicy_Unknown() when unknown != null:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeBillingPolicy_Metered value)  metered,required TResult Function( BridgeBillingPolicy_Subscription value)  subscription,required TResult Function( BridgeBillingPolicy_NoCharge value)  noCharge,required TResult Function( BridgeBillingPolicy_Unknown value)  unknown,}){
final _that = this;
switch (_that) {
case BridgeBillingPolicy_Metered():
return metered(_that);case BridgeBillingPolicy_Subscription():
return subscription(_that);case BridgeBillingPolicy_NoCharge():
return noCharge(_that);case BridgeBillingPolicy_Unknown():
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeBillingPolicy_Metered value)?  metered,TResult? Function( BridgeBillingPolicy_Subscription value)?  subscription,TResult? Function( BridgeBillingPolicy_NoCharge value)?  noCharge,TResult? Function( BridgeBillingPolicy_Unknown value)?  unknown,}){
final _that = this;
switch (_that) {
case BridgeBillingPolicy_Metered() when metered != null:
return metered(_that);case BridgeBillingPolicy_Subscription() when subscription != null:
return subscription(_that);case BridgeBillingPolicy_NoCharge() when noCharge != null:
return noCharge(_that);case BridgeBillingPolicy_Unknown() when unknown != null:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeAccountTariff tariff)?  metered,TResult Function( BridgeOveragePolicy overage)?  subscription,TResult Function()?  noCharge,TResult Function()?  unknown,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeBillingPolicy_Metered() when metered != null:
return metered(_that.tariff);case BridgeBillingPolicy_Subscription() when subscription != null:
return subscription(_that.overage);case BridgeBillingPolicy_NoCharge() when noCharge != null:
return noCharge();case BridgeBillingPolicy_Unknown() when unknown != null:
return unknown();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeAccountTariff tariff)  metered,required TResult Function( BridgeOveragePolicy overage)  subscription,required TResult Function()  noCharge,required TResult Function()  unknown,}) {final _that = this;
switch (_that) {
case BridgeBillingPolicy_Metered():
return metered(_that.tariff);case BridgeBillingPolicy_Subscription():
return subscription(_that.overage);case BridgeBillingPolicy_NoCharge():
return noCharge();case BridgeBillingPolicy_Unknown():
return unknown();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeAccountTariff tariff)?  metered,TResult? Function( BridgeOveragePolicy overage)?  subscription,TResult? Function()?  noCharge,TResult? Function()?  unknown,}) {final _that = this;
switch (_that) {
case BridgeBillingPolicy_Metered() when metered != null:
return metered(_that.tariff);case BridgeBillingPolicy_Subscription() when subscription != null:
return subscription(_that.overage);case BridgeBillingPolicy_NoCharge() when noCharge != null:
return noCharge();case BridgeBillingPolicy_Unknown() when unknown != null:
return unknown();case _:
  return null;

}
}

}

/// @nodoc


class BridgeBillingPolicy_Metered extends BridgeBillingPolicy {
  const BridgeBillingPolicy_Metered({required this.tariff}): super._();


 final  BridgeAccountTariff tariff;

/// Create a copy of BridgeBillingPolicy
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeBillingPolicy_MeteredCopyWith<BridgeBillingPolicy_Metered> get copyWith => _$BridgeBillingPolicy_MeteredCopyWithImpl<BridgeBillingPolicy_Metered>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeBillingPolicy_Metered&&(identical(other.tariff, tariff) || other.tariff == tariff));
}


@override
int get hashCode {
    return Object.hash(runtimeType,tariff);
}

@override
String toString() {
    return 'BridgeBillingPolicy.metered(tariff: $tariff)';
}


}

/// @nodoc
abstract mixin class $BridgeBillingPolicy_MeteredCopyWith<$Res> implements $BridgeBillingPolicyCopyWith<$Res> {
  factory $BridgeBillingPolicy_MeteredCopyWith(BridgeBillingPolicy_Metered value, $Res Function(BridgeBillingPolicy_Metered) _then) = _$BridgeBillingPolicy_MeteredCopyWithImpl;
@useResult
$Res call({
 BridgeAccountTariff tariff
});


$BridgeAccountTariffCopyWith<$Res> get tariff;

}
/// @nodoc
class _$BridgeBillingPolicy_MeteredCopyWithImpl<$Res>
    implements $BridgeBillingPolicy_MeteredCopyWith<$Res> {
  _$BridgeBillingPolicy_MeteredCopyWithImpl(this._self, this._then);

  final BridgeBillingPolicy_Metered _self;
  final $Res Function(BridgeBillingPolicy_Metered) _then;

/// Create a copy of BridgeBillingPolicy
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? tariff = null,}) {
  return _then(BridgeBillingPolicy_Metered(
tariff: null == tariff ? _self.tariff : tariff // ignore: cast_nullable_to_non_nullable
as BridgeAccountTariff,
  ));
}

/// Create a copy of BridgeBillingPolicy
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeAccountTariffCopyWith<$Res> get tariff {

  return $BridgeAccountTariffCopyWith<$Res>(_self.tariff, (value) {
    return _then(_self.copyWith(tariff: value));
  });
}
}

/// @nodoc


class BridgeBillingPolicy_Subscription extends BridgeBillingPolicy {
  const BridgeBillingPolicy_Subscription({required this.overage}): super._();


 final  BridgeOveragePolicy overage;

/// Create a copy of BridgeBillingPolicy
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeBillingPolicy_SubscriptionCopyWith<BridgeBillingPolicy_Subscription> get copyWith => _$BridgeBillingPolicy_SubscriptionCopyWithImpl<BridgeBillingPolicy_Subscription>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeBillingPolicy_Subscription&&(identical(other.overage, overage) || other.overage == overage));
}


@override
int get hashCode {
    return Object.hash(runtimeType,overage);
}

@override
String toString() {
    return 'BridgeBillingPolicy.subscription(overage: $overage)';
}


}

/// @nodoc
abstract mixin class $BridgeBillingPolicy_SubscriptionCopyWith<$Res> implements $BridgeBillingPolicyCopyWith<$Res> {
  factory $BridgeBillingPolicy_SubscriptionCopyWith(BridgeBillingPolicy_Subscription value, $Res Function(BridgeBillingPolicy_Subscription) _then) = _$BridgeBillingPolicy_SubscriptionCopyWithImpl;
@useResult
$Res call({
 BridgeOveragePolicy overage
});


$BridgeOveragePolicyCopyWith<$Res> get overage;

}
/// @nodoc
class _$BridgeBillingPolicy_SubscriptionCopyWithImpl<$Res>
    implements $BridgeBillingPolicy_SubscriptionCopyWith<$Res> {
  _$BridgeBillingPolicy_SubscriptionCopyWithImpl(this._self, this._then);

  final BridgeBillingPolicy_Subscription _self;
  final $Res Function(BridgeBillingPolicy_Subscription) _then;

/// Create a copy of BridgeBillingPolicy
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? overage = null,}) {
  return _then(BridgeBillingPolicy_Subscription(
overage: null == overage ? _self.overage : overage // ignore: cast_nullable_to_non_nullable
as BridgeOveragePolicy,
  ));
}

/// Create a copy of BridgeBillingPolicy
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeOveragePolicyCopyWith<$Res> get overage {

  return $BridgeOveragePolicyCopyWith<$Res>(_self.overage, (value) {
    return _then(_self.copyWith(overage: value));
  });
}
}

/// @nodoc


class BridgeBillingPolicy_NoCharge extends BridgeBillingPolicy {
  const BridgeBillingPolicy_NoCharge(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeBillingPolicy_NoCharge);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeBillingPolicy.noCharge()';
}


}




/// @nodoc


class BridgeBillingPolicy_Unknown extends BridgeBillingPolicy {
  const BridgeBillingPolicy_Unknown(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeBillingPolicy_Unknown);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeBillingPolicy.unknown()';
}


}




/// @nodoc
mixin _$BridgeOveragePolicy {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeOveragePolicy);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeOveragePolicy()';
}


}

/// @nodoc
class $BridgeOveragePolicyCopyWith<$Res>  {
$BridgeOveragePolicyCopyWith(BridgeOveragePolicy _, $Res Function(BridgeOveragePolicy) __);
}


/// Adds pattern-matching-related methods to [BridgeOveragePolicy].
extension BridgeOveragePolicyPatterns on BridgeOveragePolicy {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeOveragePolicy_Included value)?  included,TResult Function( BridgeOveragePolicy_Metered value)?  metered,TResult Function( BridgeOveragePolicy_Unknown value)?  unknown,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeOveragePolicy_Included() when included != null:
return included(_that);case BridgeOveragePolicy_Metered() when metered != null:
return metered(_that);case BridgeOveragePolicy_Unknown() when unknown != null:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeOveragePolicy_Included value)  included,required TResult Function( BridgeOveragePolicy_Metered value)  metered,required TResult Function( BridgeOveragePolicy_Unknown value)  unknown,}){
final _that = this;
switch (_that) {
case BridgeOveragePolicy_Included():
return included(_that);case BridgeOveragePolicy_Metered():
return metered(_that);case BridgeOveragePolicy_Unknown():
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeOveragePolicy_Included value)?  included,TResult? Function( BridgeOveragePolicy_Metered value)?  metered,TResult? Function( BridgeOveragePolicy_Unknown value)?  unknown,}){
final _that = this;
switch (_that) {
case BridgeOveragePolicy_Included() when included != null:
return included(_that);case BridgeOveragePolicy_Metered() when metered != null:
return metered(_that);case BridgeOveragePolicy_Unknown() when unknown != null:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  included,TResult Function( BridgeAccountTariff field0)?  metered,TResult Function()?  unknown,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeOveragePolicy_Included() when included != null:
return included();case BridgeOveragePolicy_Metered() when metered != null:
return metered(_that.field0);case BridgeOveragePolicy_Unknown() when unknown != null:
return unknown();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  included,required TResult Function( BridgeAccountTariff field0)  metered,required TResult Function()  unknown,}) {final _that = this;
switch (_that) {
case BridgeOveragePolicy_Included():
return included();case BridgeOveragePolicy_Metered():
return metered(_that.field0);case BridgeOveragePolicy_Unknown():
return unknown();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  included,TResult? Function( BridgeAccountTariff field0)?  metered,TResult? Function()?  unknown,}) {final _that = this;
switch (_that) {
case BridgeOveragePolicy_Included() when included != null:
return included();case BridgeOveragePolicy_Metered() when metered != null:
return metered(_that.field0);case BridgeOveragePolicy_Unknown() when unknown != null:
return unknown();case _:
  return null;

}
}

}

/// @nodoc


class BridgeOveragePolicy_Included extends BridgeOveragePolicy {
  const BridgeOveragePolicy_Included(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeOveragePolicy_Included);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeOveragePolicy.included()';
}


}




/// @nodoc


class BridgeOveragePolicy_Metered extends BridgeOveragePolicy {
  const BridgeOveragePolicy_Metered(this.field0): super._();


 final  BridgeAccountTariff field0;

/// Create a copy of BridgeOveragePolicy
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeOveragePolicy_MeteredCopyWith<BridgeOveragePolicy_Metered> get copyWith => _$BridgeOveragePolicy_MeteredCopyWithImpl<BridgeOveragePolicy_Metered>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeOveragePolicy_Metered&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeOveragePolicy.metered(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeOveragePolicy_MeteredCopyWith<$Res> implements $BridgeOveragePolicyCopyWith<$Res> {
  factory $BridgeOveragePolicy_MeteredCopyWith(BridgeOveragePolicy_Metered value, $Res Function(BridgeOveragePolicy_Metered) _then) = _$BridgeOveragePolicy_MeteredCopyWithImpl;
@useResult
$Res call({
 BridgeAccountTariff field0
});


$BridgeAccountTariffCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeOveragePolicy_MeteredCopyWithImpl<$Res>
    implements $BridgeOveragePolicy_MeteredCopyWith<$Res> {
  _$BridgeOveragePolicy_MeteredCopyWithImpl(this._self, this._then);

  final BridgeOveragePolicy_Metered _self;
  final $Res Function(BridgeOveragePolicy_Metered) _then;

/// Create a copy of BridgeOveragePolicy
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeOveragePolicy_Metered(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAccountTariff,
  ));
}

/// Create a copy of BridgeOveragePolicy
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeAccountTariffCopyWith<$Res> get field0 {

  return $BridgeAccountTariffCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeOveragePolicy_Unknown extends BridgeOveragePolicy {
  const BridgeOveragePolicy_Unknown(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeOveragePolicy_Unknown);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeOveragePolicy.unknown()';
}


}




/// @nodoc
mixin _$BridgeTariffRates {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeTariffRates);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeTariffRates()';
}


}

/// @nodoc
class $BridgeTariffRatesCopyWith<$Res>  {
$BridgeTariffRatesCopyWith(BridgeTariffRates _, $Res Function(BridgeTariffRates) __);
}


/// Adds pattern-matching-related methods to [BridgeTariffRates].
extension BridgeTariffRatesPatterns on BridgeTariffRates {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeTariffRates_Unknown value)?  unknown,TResult Function( BridgeTariffRates_Rates value)?  rates,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeTariffRates_Unknown() when unknown != null:
return unknown(_that);case BridgeTariffRates_Rates() when rates != null:
return rates(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeTariffRates_Unknown value)  unknown,required TResult Function( BridgeTariffRates_Rates value)  rates,}){
final _that = this;
switch (_that) {
case BridgeTariffRates_Unknown():
return unknown(_that);case BridgeTariffRates_Rates():
return rates(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeTariffRates_Unknown value)?  unknown,TResult? Function( BridgeTariffRates_Rates value)?  rates,}){
final _that = this;
switch (_that) {
case BridgeTariffRates_Unknown() when unknown != null:
return unknown(_that);case BridgeTariffRates_Rates() when rates != null:
return rates(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  unknown,TResult Function( String currency,  List<BridgeTokenPriceTier> tiers,  BridgeWeeklyPriceAdjustment? weeklyAdjustment)?  rates,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeTariffRates_Unknown() when unknown != null:
return unknown();case BridgeTariffRates_Rates() when rates != null:
return rates(_that.currency,_that.tiers,_that.weeklyAdjustment);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  unknown,required TResult Function( String currency,  List<BridgeTokenPriceTier> tiers,  BridgeWeeklyPriceAdjustment? weeklyAdjustment)  rates,}) {final _that = this;
switch (_that) {
case BridgeTariffRates_Unknown():
return unknown();case BridgeTariffRates_Rates():
return rates(_that.currency,_that.tiers,_that.weeklyAdjustment);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  unknown,TResult? Function( String currency,  List<BridgeTokenPriceTier> tiers,  BridgeWeeklyPriceAdjustment? weeklyAdjustment)?  rates,}) {final _that = this;
switch (_that) {
case BridgeTariffRates_Unknown() when unknown != null:
return unknown();case BridgeTariffRates_Rates() when rates != null:
return rates(_that.currency,_that.tiers,_that.weeklyAdjustment);case _:
  return null;

}
}

}

/// @nodoc


class BridgeTariffRates_Unknown extends BridgeTariffRates {
  const BridgeTariffRates_Unknown(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeTariffRates_Unknown);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeTariffRates.unknown()';
}


}




/// @nodoc


class BridgeTariffRates_Rates extends BridgeTariffRates {
  const BridgeTariffRates_Rates({required this.currency, required  List<BridgeTokenPriceTier> tiers, this.weeklyAdjustment}): _tiers = tiers,super._();


 final  String currency;
 final  List<BridgeTokenPriceTier> _tiers;
 List<BridgeTokenPriceTier> get tiers {
  if (_tiers is EqualUnmodifiableListView) return _tiers;
  // ignore: implicit_dynamic_type
  return EqualUnmodifiableListView(_tiers);
}

 final  BridgeWeeklyPriceAdjustment? weeklyAdjustment;

/// Create a copy of BridgeTariffRates
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeTariffRates_RatesCopyWith<BridgeTariffRates_Rates> get copyWith => _$BridgeTariffRates_RatesCopyWithImpl<BridgeTariffRates_Rates>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeTariffRates_Rates&&(identical(other.currency, currency) || other.currency == currency)&&const DeepCollectionEquality().equals(other.tiers, _tiers)&&(identical(other.weeklyAdjustment, weeklyAdjustment) || other.weeklyAdjustment == weeklyAdjustment));
}


@override
int get hashCode {
    return Object.hash(runtimeType,currency,const DeepCollectionEquality().hash(_tiers),weeklyAdjustment);
}

@override
String toString() {
    return 'BridgeTariffRates.rates(currency: $currency, tiers: $tiers, weeklyAdjustment: $weeklyAdjustment)';
}


}

/// @nodoc
abstract mixin class $BridgeTariffRates_RatesCopyWith<$Res> implements $BridgeTariffRatesCopyWith<$Res> {
  factory $BridgeTariffRates_RatesCopyWith(BridgeTariffRates_Rates value, $Res Function(BridgeTariffRates_Rates) _then) = _$BridgeTariffRates_RatesCopyWithImpl;
@useResult
$Res call({
 String currency, List<BridgeTokenPriceTier> tiers, BridgeWeeklyPriceAdjustment? weeklyAdjustment
});




}
/// @nodoc
class _$BridgeTariffRates_RatesCopyWithImpl<$Res>
    implements $BridgeTariffRates_RatesCopyWith<$Res> {
  _$BridgeTariffRates_RatesCopyWithImpl(this._self, this._then);

  final BridgeTariffRates_Rates _self;
  final $Res Function(BridgeTariffRates_Rates) _then;

/// Create a copy of BridgeTariffRates
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? currency = null,Object? tiers = null,Object? weeklyAdjustment = freezed,}) {
  return _then(BridgeTariffRates_Rates(
currency: null == currency ? _self.currency : currency // ignore: cast_nullable_to_non_nullable
as String,tiers: null == tiers ? _self._tiers : tiers // ignore: cast_nullable_to_non_nullable
as List<BridgeTokenPriceTier>,weeklyAdjustment: freezed == weeklyAdjustment ? _self.weeklyAdjustment : weeklyAdjustment // ignore: cast_nullable_to_non_nullable
as BridgeWeeklyPriceAdjustment?,
  ));
}


}

// dart format on
