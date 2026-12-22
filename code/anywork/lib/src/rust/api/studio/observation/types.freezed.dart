// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'types.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeObservationFrame {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationFrame);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationFrame()';
}


}

/// @nodoc
class $BridgeObservationFrameCopyWith<$Res>  {
$BridgeObservationFrameCopyWith(BridgeObservationFrame _, $Res Function(BridgeObservationFrame) __);
}


/// Adds pattern-matching-related methods to [BridgeObservationFrame].
extension BridgeObservationFramePatterns on BridgeObservationFrame {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeObservationFrame_Snapshot value)?  snapshot,TResult Function( BridgeObservationFrame_Deleted value)?  deleted,TResult Function( BridgeObservationFrame_Closed value)?  closed,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeObservationFrame_Snapshot() when snapshot != null:
return snapshot(_that);case BridgeObservationFrame_Deleted() when deleted != null:
return deleted(_that);case BridgeObservationFrame_Closed() when closed != null:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeObservationFrame_Snapshot value)  snapshot,required TResult Function( BridgeObservationFrame_Deleted value)  deleted,required TResult Function( BridgeObservationFrame_Closed value)  closed,}){
final _that = this;
switch (_that) {
case BridgeObservationFrame_Snapshot():
return snapshot(_that);case BridgeObservationFrame_Deleted():
return deleted(_that);case BridgeObservationFrame_Closed():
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeObservationFrame_Snapshot value)?  snapshot,TResult? Function( BridgeObservationFrame_Deleted value)?  deleted,TResult? Function( BridgeObservationFrame_Closed value)?  closed,}){
final _that = this;
switch (_that) {
case BridgeObservationFrame_Snapshot() when snapshot != null:
return snapshot(_that);case BridgeObservationFrame_Deleted() when deleted != null:
return deleted(_that);case BridgeObservationFrame_Closed() when closed != null:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeObservationStamp stamp,  BridgeObservationValue value)?  snapshot,TResult Function( String resourceKey,  String ownerEpoch,  BigInt? revision)?  deleted,TResult Function()?  closed,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeObservationFrame_Snapshot() when snapshot != null:
return snapshot(_that.stamp,_that.value);case BridgeObservationFrame_Deleted() when deleted != null:
return deleted(_that.resourceKey,_that.ownerEpoch,_that.revision);case BridgeObservationFrame_Closed() when closed != null:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeObservationStamp stamp,  BridgeObservationValue value)  snapshot,required TResult Function( String resourceKey,  String ownerEpoch,  BigInt? revision)  deleted,required TResult Function()  closed,}) {final _that = this;
switch (_that) {
case BridgeObservationFrame_Snapshot():
return snapshot(_that.stamp,_that.value);case BridgeObservationFrame_Deleted():
return deleted(_that.resourceKey,_that.ownerEpoch,_that.revision);case BridgeObservationFrame_Closed():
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeObservationStamp stamp,  BridgeObservationValue value)?  snapshot,TResult? Function( String resourceKey,  String ownerEpoch,  BigInt? revision)?  deleted,TResult? Function()?  closed,}) {final _that = this;
switch (_that) {
case BridgeObservationFrame_Snapshot() when snapshot != null:
return snapshot(_that.stamp,_that.value);case BridgeObservationFrame_Deleted() when deleted != null:
return deleted(_that.resourceKey,_that.ownerEpoch,_that.revision);case BridgeObservationFrame_Closed() when closed != null:
return closed();case _:
  return null;

}
}

}

/// @nodoc


class BridgeObservationFrame_Snapshot extends BridgeObservationFrame {
  const BridgeObservationFrame_Snapshot({required this.stamp, required this.value}): super._();


 final  BridgeObservationStamp stamp;
 final  BridgeObservationValue value;

/// Create a copy of BridgeObservationFrame
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationFrame_SnapshotCopyWith<BridgeObservationFrame_Snapshot> get copyWith => _$BridgeObservationFrame_SnapshotCopyWithImpl<BridgeObservationFrame_Snapshot>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationFrame_Snapshot&&(identical(other.stamp, stamp) || other.stamp == stamp)&&(identical(other.value, value) || other.value == value));
}


@override
int get hashCode {
    return Object.hash(runtimeType,stamp,value);
}

@override
String toString() {
    return 'BridgeObservationFrame.snapshot(stamp: $stamp, value: $value)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationFrame_SnapshotCopyWith<$Res> implements $BridgeObservationFrameCopyWith<$Res> {
  factory $BridgeObservationFrame_SnapshotCopyWith(BridgeObservationFrame_Snapshot value, $Res Function(BridgeObservationFrame_Snapshot) _then) = _$BridgeObservationFrame_SnapshotCopyWithImpl;
@useResult
$Res call({
 BridgeObservationStamp stamp, BridgeObservationValue value
});


$BridgeObservationValueCopyWith<$Res> get value;

}
/// @nodoc
class _$BridgeObservationFrame_SnapshotCopyWithImpl<$Res>
    implements $BridgeObservationFrame_SnapshotCopyWith<$Res> {
  _$BridgeObservationFrame_SnapshotCopyWithImpl(this._self, this._then);

  final BridgeObservationFrame_Snapshot _self;
  final $Res Function(BridgeObservationFrame_Snapshot) _then;

/// Create a copy of BridgeObservationFrame
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? stamp = null,Object? value = null,}) {
  return _then(BridgeObservationFrame_Snapshot(
stamp: null == stamp ? _self.stamp : stamp // ignore: cast_nullable_to_non_nullable
as BridgeObservationStamp,value: null == value ? _self.value : value // ignore: cast_nullable_to_non_nullable
as BridgeObservationValue,
  ));
}

/// Create a copy of BridgeObservationFrame
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeObservationValueCopyWith<$Res> get value {

  return $BridgeObservationValueCopyWith<$Res>(_self.value, (value) {
    return _then(_self.copyWith(value: value));
  });
}
}

/// @nodoc


class BridgeObservationFrame_Deleted extends BridgeObservationFrame {
  const BridgeObservationFrame_Deleted({required this.resourceKey, required this.ownerEpoch, this.revision}): super._();


 final  String resourceKey;
 final  String ownerEpoch;
 final  BigInt? revision;

/// Create a copy of BridgeObservationFrame
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationFrame_DeletedCopyWith<BridgeObservationFrame_Deleted> get copyWith => _$BridgeObservationFrame_DeletedCopyWithImpl<BridgeObservationFrame_Deleted>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationFrame_Deleted&&(identical(other.resourceKey, resourceKey) || other.resourceKey == resourceKey)&&(identical(other.ownerEpoch, ownerEpoch) || other.ownerEpoch == ownerEpoch)&&(identical(other.revision, revision) || other.revision == revision));
}


@override
int get hashCode {
    return Object.hash(runtimeType,resourceKey,ownerEpoch,revision);
}

@override
String toString() {
    return 'BridgeObservationFrame.deleted(resourceKey: $resourceKey, ownerEpoch: $ownerEpoch, revision: $revision)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationFrame_DeletedCopyWith<$Res> implements $BridgeObservationFrameCopyWith<$Res> {
  factory $BridgeObservationFrame_DeletedCopyWith(BridgeObservationFrame_Deleted value, $Res Function(BridgeObservationFrame_Deleted) _then) = _$BridgeObservationFrame_DeletedCopyWithImpl;
@useResult
$Res call({
 String resourceKey, String ownerEpoch, BigInt? revision
});




}
/// @nodoc
class _$BridgeObservationFrame_DeletedCopyWithImpl<$Res>
    implements $BridgeObservationFrame_DeletedCopyWith<$Res> {
  _$BridgeObservationFrame_DeletedCopyWithImpl(this._self, this._then);

  final BridgeObservationFrame_Deleted _self;
  final $Res Function(BridgeObservationFrame_Deleted) _then;

/// Create a copy of BridgeObservationFrame
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? resourceKey = null,Object? ownerEpoch = null,Object? revision = freezed,}) {
  return _then(BridgeObservationFrame_Deleted(
resourceKey: null == resourceKey ? _self.resourceKey : resourceKey // ignore: cast_nullable_to_non_nullable
as String,ownerEpoch: null == ownerEpoch ? _self.ownerEpoch : ownerEpoch // ignore: cast_nullable_to_non_nullable
as String,revision: freezed == revision ? _self.revision : revision // ignore: cast_nullable_to_non_nullable
as BigInt?,
  ));
}


}

/// @nodoc


class BridgeObservationFrame_Closed extends BridgeObservationFrame {
  const BridgeObservationFrame_Closed(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationFrame_Closed);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationFrame.closed()';
}


}




/// @nodoc
mixin _$BridgeObservationRequest {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest()';
}


}

/// @nodoc
class $BridgeObservationRequestCopyWith<$Res>  {
$BridgeObservationRequestCopyWith(BridgeObservationRequest _, $Res Function(BridgeObservationRequest) __);
}


/// Adds pattern-matching-related methods to [BridgeObservationRequest].
extension BridgeObservationRequestPatterns on BridgeObservationRequest {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeObservationRequest_AgentStatistics value)?  agentStatistics,TResult Function( BridgeObservationRequest_TokenSpeed value)?  tokenSpeed,TResult Function( BridgeObservationRequest_RecoveryState value)?  recoveryState,TResult Function( BridgeObservationRequest_ProjectDirectory value)?  projectDirectory,TResult Function( BridgeObservationRequest_AgentDirectory value)?  agentDirectory,TResult Function( BridgeObservationRequest_SessionAgents value)?  sessionAgents,TResult Function( BridgeObservationRequest_SettingsConfig value)?  settingsConfig,TResult Function( BridgeObservationRequest_ModelCatalog value)?  modelCatalog,TResult Function( BridgeObservationRequest_McpCatalog value)?  mcpCatalog,TResult Function( BridgeObservationRequest_ThreadMcp value)?  threadMcp,TResult Function( BridgeObservationRequest_ThreadLsp value)?  threadLsp,TResult Function( BridgeObservationRequest_Lsp value)?  lsp,TResult Function( BridgeObservationRequest_Skills value)?  skills,TResult Function( BridgeObservationRequest_ThreadModeCatalog value)?  threadModeCatalog,TResult Function( BridgeObservationRequest_SessionCosts value)?  sessionCosts,TResult Function( BridgeObservationRequest_ChildInteractions value)?  childInteractions,TResult Function( BridgeObservationRequest_Updater value)?  updater,TResult Function( BridgeObservationRequest_Persistence value)?  persistence,TResult Function( BridgeObservationRequest_PersistenceQueue value)?  persistenceQueue,TResult Function( BridgeObservationRequest_AgentProfiles value)?  agentProfiles,TResult Function( BridgeObservationRequest_Bots value)?  bots,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeObservationRequest_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that);case BridgeObservationRequest_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that);case BridgeObservationRequest_RecoveryState() when recoveryState != null:
return recoveryState(_that);case BridgeObservationRequest_ProjectDirectory() when projectDirectory != null:
return projectDirectory(_that);case BridgeObservationRequest_AgentDirectory() when agentDirectory != null:
return agentDirectory(_that);case BridgeObservationRequest_SessionAgents() when sessionAgents != null:
return sessionAgents(_that);case BridgeObservationRequest_SettingsConfig() when settingsConfig != null:
return settingsConfig(_that);case BridgeObservationRequest_ModelCatalog() when modelCatalog != null:
return modelCatalog(_that);case BridgeObservationRequest_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that);case BridgeObservationRequest_ThreadMcp() when threadMcp != null:
return threadMcp(_that);case BridgeObservationRequest_ThreadLsp() when threadLsp != null:
return threadLsp(_that);case BridgeObservationRequest_Lsp() when lsp != null:
return lsp(_that);case BridgeObservationRequest_Skills() when skills != null:
return skills(_that);case BridgeObservationRequest_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog(_that);case BridgeObservationRequest_SessionCosts() when sessionCosts != null:
return sessionCosts(_that);case BridgeObservationRequest_ChildInteractions() when childInteractions != null:
return childInteractions(_that);case BridgeObservationRequest_Updater() when updater != null:
return updater(_that);case BridgeObservationRequest_Persistence() when persistence != null:
return persistence(_that);case BridgeObservationRequest_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue(_that);case BridgeObservationRequest_AgentProfiles() when agentProfiles != null:
return agentProfiles(_that);case BridgeObservationRequest_Bots() when bots != null:
return bots(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeObservationRequest_AgentStatistics value)  agentStatistics,required TResult Function( BridgeObservationRequest_TokenSpeed value)  tokenSpeed,required TResult Function( BridgeObservationRequest_RecoveryState value)  recoveryState,required TResult Function( BridgeObservationRequest_ProjectDirectory value)  projectDirectory,required TResult Function( BridgeObservationRequest_AgentDirectory value)  agentDirectory,required TResult Function( BridgeObservationRequest_SessionAgents value)  sessionAgents,required TResult Function( BridgeObservationRequest_SettingsConfig value)  settingsConfig,required TResult Function( BridgeObservationRequest_ModelCatalog value)  modelCatalog,required TResult Function( BridgeObservationRequest_McpCatalog value)  mcpCatalog,required TResult Function( BridgeObservationRequest_ThreadMcp value)  threadMcp,required TResult Function( BridgeObservationRequest_ThreadLsp value)  threadLsp,required TResult Function( BridgeObservationRequest_Lsp value)  lsp,required TResult Function( BridgeObservationRequest_Skills value)  skills,required TResult Function( BridgeObservationRequest_ThreadModeCatalog value)  threadModeCatalog,required TResult Function( BridgeObservationRequest_SessionCosts value)  sessionCosts,required TResult Function( BridgeObservationRequest_ChildInteractions value)  childInteractions,required TResult Function( BridgeObservationRequest_Updater value)  updater,required TResult Function( BridgeObservationRequest_Persistence value)  persistence,required TResult Function( BridgeObservationRequest_PersistenceQueue value)  persistenceQueue,required TResult Function( BridgeObservationRequest_AgentProfiles value)  agentProfiles,required TResult Function( BridgeObservationRequest_Bots value)  bots,}){
final _that = this;
switch (_that) {
case BridgeObservationRequest_AgentStatistics():
return agentStatistics(_that);case BridgeObservationRequest_TokenSpeed():
return tokenSpeed(_that);case BridgeObservationRequest_RecoveryState():
return recoveryState(_that);case BridgeObservationRequest_ProjectDirectory():
return projectDirectory(_that);case BridgeObservationRequest_AgentDirectory():
return agentDirectory(_that);case BridgeObservationRequest_SessionAgents():
return sessionAgents(_that);case BridgeObservationRequest_SettingsConfig():
return settingsConfig(_that);case BridgeObservationRequest_ModelCatalog():
return modelCatalog(_that);case BridgeObservationRequest_McpCatalog():
return mcpCatalog(_that);case BridgeObservationRequest_ThreadMcp():
return threadMcp(_that);case BridgeObservationRequest_ThreadLsp():
return threadLsp(_that);case BridgeObservationRequest_Lsp():
return lsp(_that);case BridgeObservationRequest_Skills():
return skills(_that);case BridgeObservationRequest_ThreadModeCatalog():
return threadModeCatalog(_that);case BridgeObservationRequest_SessionCosts():
return sessionCosts(_that);case BridgeObservationRequest_ChildInteractions():
return childInteractions(_that);case BridgeObservationRequest_Updater():
return updater(_that);case BridgeObservationRequest_Persistence():
return persistence(_that);case BridgeObservationRequest_PersistenceQueue():
return persistenceQueue(_that);case BridgeObservationRequest_AgentProfiles():
return agentProfiles(_that);case BridgeObservationRequest_Bots():
return bots(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeObservationRequest_AgentStatistics value)?  agentStatistics,TResult? Function( BridgeObservationRequest_TokenSpeed value)?  tokenSpeed,TResult? Function( BridgeObservationRequest_RecoveryState value)?  recoveryState,TResult? Function( BridgeObservationRequest_ProjectDirectory value)?  projectDirectory,TResult? Function( BridgeObservationRequest_AgentDirectory value)?  agentDirectory,TResult? Function( BridgeObservationRequest_SessionAgents value)?  sessionAgents,TResult? Function( BridgeObservationRequest_SettingsConfig value)?  settingsConfig,TResult? Function( BridgeObservationRequest_ModelCatalog value)?  modelCatalog,TResult? Function( BridgeObservationRequest_McpCatalog value)?  mcpCatalog,TResult? Function( BridgeObservationRequest_ThreadMcp value)?  threadMcp,TResult? Function( BridgeObservationRequest_ThreadLsp value)?  threadLsp,TResult? Function( BridgeObservationRequest_Lsp value)?  lsp,TResult? Function( BridgeObservationRequest_Skills value)?  skills,TResult? Function( BridgeObservationRequest_ThreadModeCatalog value)?  threadModeCatalog,TResult? Function( BridgeObservationRequest_SessionCosts value)?  sessionCosts,TResult? Function( BridgeObservationRequest_ChildInteractions value)?  childInteractions,TResult? Function( BridgeObservationRequest_Updater value)?  updater,TResult? Function( BridgeObservationRequest_Persistence value)?  persistence,TResult? Function( BridgeObservationRequest_PersistenceQueue value)?  persistenceQueue,TResult? Function( BridgeObservationRequest_AgentProfiles value)?  agentProfiles,TResult? Function( BridgeObservationRequest_Bots value)?  bots,}){
final _that = this;
switch (_that) {
case BridgeObservationRequest_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that);case BridgeObservationRequest_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that);case BridgeObservationRequest_RecoveryState() when recoveryState != null:
return recoveryState(_that);case BridgeObservationRequest_ProjectDirectory() when projectDirectory != null:
return projectDirectory(_that);case BridgeObservationRequest_AgentDirectory() when agentDirectory != null:
return agentDirectory(_that);case BridgeObservationRequest_SessionAgents() when sessionAgents != null:
return sessionAgents(_that);case BridgeObservationRequest_SettingsConfig() when settingsConfig != null:
return settingsConfig(_that);case BridgeObservationRequest_ModelCatalog() when modelCatalog != null:
return modelCatalog(_that);case BridgeObservationRequest_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that);case BridgeObservationRequest_ThreadMcp() when threadMcp != null:
return threadMcp(_that);case BridgeObservationRequest_ThreadLsp() when threadLsp != null:
return threadLsp(_that);case BridgeObservationRequest_Lsp() when lsp != null:
return lsp(_that);case BridgeObservationRequest_Skills() when skills != null:
return skills(_that);case BridgeObservationRequest_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog(_that);case BridgeObservationRequest_SessionCosts() when sessionCosts != null:
return sessionCosts(_that);case BridgeObservationRequest_ChildInteractions() when childInteractions != null:
return childInteractions(_that);case BridgeObservationRequest_Updater() when updater != null:
return updater(_that);case BridgeObservationRequest_Persistence() when persistence != null:
return persistence(_that);case BridgeObservationRequest_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue(_that);case BridgeObservationRequest_AgentProfiles() when agentProfiles != null:
return agentProfiles(_that);case BridgeObservationRequest_Bots() when bots != null:
return bots(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeAgentKey field0)?  agentStatistics,TResult Function( BridgeAgentKey field0)?  tokenSpeed,TResult Function()?  recoveryState,TResult Function()?  projectDirectory,TResult Function()?  agentDirectory,TResult Function( String sessionId)?  sessionAgents,TResult Function()?  settingsConfig,TResult Function()?  modelCatalog,TResult Function( BridgeMcpScope scope)?  mcpCatalog,TResult Function( String threadId)?  threadMcp,TResult Function( String threadId)?  threadLsp,TResult Function()?  lsp,TResult Function( String workspaceId)?  skills,TResult Function()?  threadModeCatalog,TResult Function( String sessionId)?  sessionCosts,TResult Function( String hostThreadId)?  childInteractions,TResult Function()?  updater,TResult Function()?  persistence,TResult Function()?  persistenceQueue,TResult Function()?  agentProfiles,TResult Function()?  bots,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeObservationRequest_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that.field0);case BridgeObservationRequest_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that.field0);case BridgeObservationRequest_RecoveryState() when recoveryState != null:
return recoveryState();case BridgeObservationRequest_ProjectDirectory() when projectDirectory != null:
return projectDirectory();case BridgeObservationRequest_AgentDirectory() when agentDirectory != null:
return agentDirectory();case BridgeObservationRequest_SessionAgents() when sessionAgents != null:
return sessionAgents(_that.sessionId);case BridgeObservationRequest_SettingsConfig() when settingsConfig != null:
return settingsConfig();case BridgeObservationRequest_ModelCatalog() when modelCatalog != null:
return modelCatalog();case BridgeObservationRequest_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that.scope);case BridgeObservationRequest_ThreadMcp() when threadMcp != null:
return threadMcp(_that.threadId);case BridgeObservationRequest_ThreadLsp() when threadLsp != null:
return threadLsp(_that.threadId);case BridgeObservationRequest_Lsp() when lsp != null:
return lsp();case BridgeObservationRequest_Skills() when skills != null:
return skills(_that.workspaceId);case BridgeObservationRequest_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog();case BridgeObservationRequest_SessionCosts() when sessionCosts != null:
return sessionCosts(_that.sessionId);case BridgeObservationRequest_ChildInteractions() when childInteractions != null:
return childInteractions(_that.hostThreadId);case BridgeObservationRequest_Updater() when updater != null:
return updater();case BridgeObservationRequest_Persistence() when persistence != null:
return persistence();case BridgeObservationRequest_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue();case BridgeObservationRequest_AgentProfiles() when agentProfiles != null:
return agentProfiles();case BridgeObservationRequest_Bots() when bots != null:
return bots();case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeAgentKey field0)  agentStatistics,required TResult Function( BridgeAgentKey field0)  tokenSpeed,required TResult Function()  recoveryState,required TResult Function()  projectDirectory,required TResult Function()  agentDirectory,required TResult Function( String sessionId)  sessionAgents,required TResult Function()  settingsConfig,required TResult Function()  modelCatalog,required TResult Function( BridgeMcpScope scope)  mcpCatalog,required TResult Function( String threadId)  threadMcp,required TResult Function( String threadId)  threadLsp,required TResult Function()  lsp,required TResult Function( String workspaceId)  skills,required TResult Function()  threadModeCatalog,required TResult Function( String sessionId)  sessionCosts,required TResult Function( String hostThreadId)  childInteractions,required TResult Function()  updater,required TResult Function()  persistence,required TResult Function()  persistenceQueue,required TResult Function()  agentProfiles,required TResult Function()  bots,}) {final _that = this;
switch (_that) {
case BridgeObservationRequest_AgentStatistics():
return agentStatistics(_that.field0);case BridgeObservationRequest_TokenSpeed():
return tokenSpeed(_that.field0);case BridgeObservationRequest_RecoveryState():
return recoveryState();case BridgeObservationRequest_ProjectDirectory():
return projectDirectory();case BridgeObservationRequest_AgentDirectory():
return agentDirectory();case BridgeObservationRequest_SessionAgents():
return sessionAgents(_that.sessionId);case BridgeObservationRequest_SettingsConfig():
return settingsConfig();case BridgeObservationRequest_ModelCatalog():
return modelCatalog();case BridgeObservationRequest_McpCatalog():
return mcpCatalog(_that.scope);case BridgeObservationRequest_ThreadMcp():
return threadMcp(_that.threadId);case BridgeObservationRequest_ThreadLsp():
return threadLsp(_that.threadId);case BridgeObservationRequest_Lsp():
return lsp();case BridgeObservationRequest_Skills():
return skills(_that.workspaceId);case BridgeObservationRequest_ThreadModeCatalog():
return threadModeCatalog();case BridgeObservationRequest_SessionCosts():
return sessionCosts(_that.sessionId);case BridgeObservationRequest_ChildInteractions():
return childInteractions(_that.hostThreadId);case BridgeObservationRequest_Updater():
return updater();case BridgeObservationRequest_Persistence():
return persistence();case BridgeObservationRequest_PersistenceQueue():
return persistenceQueue();case BridgeObservationRequest_AgentProfiles():
return agentProfiles();case BridgeObservationRequest_Bots():
return bots();}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeAgentKey field0)?  agentStatistics,TResult? Function( BridgeAgentKey field0)?  tokenSpeed,TResult? Function()?  recoveryState,TResult? Function()?  projectDirectory,TResult? Function()?  agentDirectory,TResult? Function( String sessionId)?  sessionAgents,TResult? Function()?  settingsConfig,TResult? Function()?  modelCatalog,TResult? Function( BridgeMcpScope scope)?  mcpCatalog,TResult? Function( String threadId)?  threadMcp,TResult? Function( String threadId)?  threadLsp,TResult? Function()?  lsp,TResult? Function( String workspaceId)?  skills,TResult? Function()?  threadModeCatalog,TResult? Function( String sessionId)?  sessionCosts,TResult? Function( String hostThreadId)?  childInteractions,TResult? Function()?  updater,TResult? Function()?  persistence,TResult? Function()?  persistenceQueue,TResult? Function()?  agentProfiles,TResult? Function()?  bots,}) {final _that = this;
switch (_that) {
case BridgeObservationRequest_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that.field0);case BridgeObservationRequest_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that.field0);case BridgeObservationRequest_RecoveryState() when recoveryState != null:
return recoveryState();case BridgeObservationRequest_ProjectDirectory() when projectDirectory != null:
return projectDirectory();case BridgeObservationRequest_AgentDirectory() when agentDirectory != null:
return agentDirectory();case BridgeObservationRequest_SessionAgents() when sessionAgents != null:
return sessionAgents(_that.sessionId);case BridgeObservationRequest_SettingsConfig() when settingsConfig != null:
return settingsConfig();case BridgeObservationRequest_ModelCatalog() when modelCatalog != null:
return modelCatalog();case BridgeObservationRequest_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that.scope);case BridgeObservationRequest_ThreadMcp() when threadMcp != null:
return threadMcp(_that.threadId);case BridgeObservationRequest_ThreadLsp() when threadLsp != null:
return threadLsp(_that.threadId);case BridgeObservationRequest_Lsp() when lsp != null:
return lsp();case BridgeObservationRequest_Skills() when skills != null:
return skills(_that.workspaceId);case BridgeObservationRequest_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog();case BridgeObservationRequest_SessionCosts() when sessionCosts != null:
return sessionCosts(_that.sessionId);case BridgeObservationRequest_ChildInteractions() when childInteractions != null:
return childInteractions(_that.hostThreadId);case BridgeObservationRequest_Updater() when updater != null:
return updater();case BridgeObservationRequest_Persistence() when persistence != null:
return persistence();case BridgeObservationRequest_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue();case BridgeObservationRequest_AgentProfiles() when agentProfiles != null:
return agentProfiles();case BridgeObservationRequest_Bots() when bots != null:
return bots();case _:
  return null;

}
}

}

/// @nodoc


class BridgeObservationRequest_AgentStatistics extends BridgeObservationRequest {
  const BridgeObservationRequest_AgentStatistics(this.field0): super._();


 final  BridgeAgentKey field0;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_AgentStatisticsCopyWith<BridgeObservationRequest_AgentStatistics> get copyWith => _$BridgeObservationRequest_AgentStatisticsCopyWithImpl<BridgeObservationRequest_AgentStatistics>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_AgentStatistics&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationRequest.agentStatistics(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_AgentStatisticsCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_AgentStatisticsCopyWith(BridgeObservationRequest_AgentStatistics value, $Res Function(BridgeObservationRequest_AgentStatistics) _then) = _$BridgeObservationRequest_AgentStatisticsCopyWithImpl;
@useResult
$Res call({
 BridgeAgentKey field0
});




}
/// @nodoc
class _$BridgeObservationRequest_AgentStatisticsCopyWithImpl<$Res>
    implements $BridgeObservationRequest_AgentStatisticsCopyWith<$Res> {
  _$BridgeObservationRequest_AgentStatisticsCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_AgentStatistics _self;
  final $Res Function(BridgeObservationRequest_AgentStatistics) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationRequest_AgentStatistics(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAgentKey,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_TokenSpeed extends BridgeObservationRequest {
  const BridgeObservationRequest_TokenSpeed(this.field0): super._();


 final  BridgeAgentKey field0;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_TokenSpeedCopyWith<BridgeObservationRequest_TokenSpeed> get copyWith => _$BridgeObservationRequest_TokenSpeedCopyWithImpl<BridgeObservationRequest_TokenSpeed>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_TokenSpeed&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationRequest.tokenSpeed(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_TokenSpeedCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_TokenSpeedCopyWith(BridgeObservationRequest_TokenSpeed value, $Res Function(BridgeObservationRequest_TokenSpeed) _then) = _$BridgeObservationRequest_TokenSpeedCopyWithImpl;
@useResult
$Res call({
 BridgeAgentKey field0
});




}
/// @nodoc
class _$BridgeObservationRequest_TokenSpeedCopyWithImpl<$Res>
    implements $BridgeObservationRequest_TokenSpeedCopyWith<$Res> {
  _$BridgeObservationRequest_TokenSpeedCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_TokenSpeed _self;
  final $Res Function(BridgeObservationRequest_TokenSpeed) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationRequest_TokenSpeed(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAgentKey,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_RecoveryState extends BridgeObservationRequest {
  const BridgeObservationRequest_RecoveryState(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_RecoveryState);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.recoveryState()';
}


}




/// @nodoc


class BridgeObservationRequest_ProjectDirectory extends BridgeObservationRequest {
  const BridgeObservationRequest_ProjectDirectory(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_ProjectDirectory);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.projectDirectory()';
}


}




/// @nodoc


class BridgeObservationRequest_AgentDirectory extends BridgeObservationRequest {
  const BridgeObservationRequest_AgentDirectory(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_AgentDirectory);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.agentDirectory()';
}


}




/// @nodoc


class BridgeObservationRequest_SessionAgents extends BridgeObservationRequest {
  const BridgeObservationRequest_SessionAgents({required this.sessionId}): super._();


 final  String sessionId;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_SessionAgentsCopyWith<BridgeObservationRequest_SessionAgents> get copyWith => _$BridgeObservationRequest_SessionAgentsCopyWithImpl<BridgeObservationRequest_SessionAgents>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_SessionAgents&&(identical(other.sessionId, sessionId) || other.sessionId == sessionId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,sessionId);
}

@override
String toString() {
    return 'BridgeObservationRequest.sessionAgents(sessionId: $sessionId)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_SessionAgentsCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_SessionAgentsCopyWith(BridgeObservationRequest_SessionAgents value, $Res Function(BridgeObservationRequest_SessionAgents) _then) = _$BridgeObservationRequest_SessionAgentsCopyWithImpl;
@useResult
$Res call({
 String sessionId
});




}
/// @nodoc
class _$BridgeObservationRequest_SessionAgentsCopyWithImpl<$Res>
    implements $BridgeObservationRequest_SessionAgentsCopyWith<$Res> {
  _$BridgeObservationRequest_SessionAgentsCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_SessionAgents _self;
  final $Res Function(BridgeObservationRequest_SessionAgents) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? sessionId = null,}) {
  return _then(BridgeObservationRequest_SessionAgents(
sessionId: null == sessionId ? _self.sessionId : sessionId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_SettingsConfig extends BridgeObservationRequest {
  const BridgeObservationRequest_SettingsConfig(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_SettingsConfig);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.settingsConfig()';
}


}




/// @nodoc


class BridgeObservationRequest_ModelCatalog extends BridgeObservationRequest {
  const BridgeObservationRequest_ModelCatalog(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_ModelCatalog);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.modelCatalog()';
}


}




/// @nodoc


class BridgeObservationRequest_McpCatalog extends BridgeObservationRequest {
  const BridgeObservationRequest_McpCatalog({required this.scope}): super._();


 final  BridgeMcpScope scope;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_McpCatalogCopyWith<BridgeObservationRequest_McpCatalog> get copyWith => _$BridgeObservationRequest_McpCatalogCopyWithImpl<BridgeObservationRequest_McpCatalog>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_McpCatalog&&(identical(other.scope, scope) || other.scope == scope));
}


@override
int get hashCode {
    return Object.hash(runtimeType,scope);
}

@override
String toString() {
    return 'BridgeObservationRequest.mcpCatalog(scope: $scope)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_McpCatalogCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_McpCatalogCopyWith(BridgeObservationRequest_McpCatalog value, $Res Function(BridgeObservationRequest_McpCatalog) _then) = _$BridgeObservationRequest_McpCatalogCopyWithImpl;
@useResult
$Res call({
 BridgeMcpScope scope
});


$BridgeMcpScopeCopyWith<$Res> get scope;

}
/// @nodoc
class _$BridgeObservationRequest_McpCatalogCopyWithImpl<$Res>
    implements $BridgeObservationRequest_McpCatalogCopyWith<$Res> {
  _$BridgeObservationRequest_McpCatalogCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_McpCatalog _self;
  final $Res Function(BridgeObservationRequest_McpCatalog) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? scope = null,}) {
  return _then(BridgeObservationRequest_McpCatalog(
scope: null == scope ? _self.scope : scope // ignore: cast_nullable_to_non_nullable
as BridgeMcpScope,
  ));
}

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeMcpScopeCopyWith<$Res> get scope {

  return $BridgeMcpScopeCopyWith<$Res>(_self.scope, (value) {
    return _then(_self.copyWith(scope: value));
  });
}
}

/// @nodoc


class BridgeObservationRequest_ThreadMcp extends BridgeObservationRequest {
  const BridgeObservationRequest_ThreadMcp({required this.threadId}): super._();


 final  String threadId;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_ThreadMcpCopyWith<BridgeObservationRequest_ThreadMcp> get copyWith => _$BridgeObservationRequest_ThreadMcpCopyWithImpl<BridgeObservationRequest_ThreadMcp>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_ThreadMcp&&(identical(other.threadId, threadId) || other.threadId == threadId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,threadId);
}

@override
String toString() {
    return 'BridgeObservationRequest.threadMcp(threadId: $threadId)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_ThreadMcpCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_ThreadMcpCopyWith(BridgeObservationRequest_ThreadMcp value, $Res Function(BridgeObservationRequest_ThreadMcp) _then) = _$BridgeObservationRequest_ThreadMcpCopyWithImpl;
@useResult
$Res call({
 String threadId
});




}
/// @nodoc
class _$BridgeObservationRequest_ThreadMcpCopyWithImpl<$Res>
    implements $BridgeObservationRequest_ThreadMcpCopyWith<$Res> {
  _$BridgeObservationRequest_ThreadMcpCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_ThreadMcp _self;
  final $Res Function(BridgeObservationRequest_ThreadMcp) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? threadId = null,}) {
  return _then(BridgeObservationRequest_ThreadMcp(
threadId: null == threadId ? _self.threadId : threadId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_ThreadLsp extends BridgeObservationRequest {
  const BridgeObservationRequest_ThreadLsp({required this.threadId}): super._();


 final  String threadId;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_ThreadLspCopyWith<BridgeObservationRequest_ThreadLsp> get copyWith => _$BridgeObservationRequest_ThreadLspCopyWithImpl<BridgeObservationRequest_ThreadLsp>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_ThreadLsp&&(identical(other.threadId, threadId) || other.threadId == threadId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,threadId);
}

@override
String toString() {
    return 'BridgeObservationRequest.threadLsp(threadId: $threadId)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_ThreadLspCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_ThreadLspCopyWith(BridgeObservationRequest_ThreadLsp value, $Res Function(BridgeObservationRequest_ThreadLsp) _then) = _$BridgeObservationRequest_ThreadLspCopyWithImpl;
@useResult
$Res call({
 String threadId
});




}
/// @nodoc
class _$BridgeObservationRequest_ThreadLspCopyWithImpl<$Res>
    implements $BridgeObservationRequest_ThreadLspCopyWith<$Res> {
  _$BridgeObservationRequest_ThreadLspCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_ThreadLsp _self;
  final $Res Function(BridgeObservationRequest_ThreadLsp) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? threadId = null,}) {
  return _then(BridgeObservationRequest_ThreadLsp(
threadId: null == threadId ? _self.threadId : threadId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_Lsp extends BridgeObservationRequest {
  const BridgeObservationRequest_Lsp(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_Lsp);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.lsp()';
}


}




/// @nodoc


class BridgeObservationRequest_Skills extends BridgeObservationRequest {
  const BridgeObservationRequest_Skills({required this.workspaceId}): super._();


 final  String workspaceId;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_SkillsCopyWith<BridgeObservationRequest_Skills> get copyWith => _$BridgeObservationRequest_SkillsCopyWithImpl<BridgeObservationRequest_Skills>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_Skills&&(identical(other.workspaceId, workspaceId) || other.workspaceId == workspaceId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,workspaceId);
}

@override
String toString() {
    return 'BridgeObservationRequest.skills(workspaceId: $workspaceId)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_SkillsCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_SkillsCopyWith(BridgeObservationRequest_Skills value, $Res Function(BridgeObservationRequest_Skills) _then) = _$BridgeObservationRequest_SkillsCopyWithImpl;
@useResult
$Res call({
 String workspaceId
});




}
/// @nodoc
class _$BridgeObservationRequest_SkillsCopyWithImpl<$Res>
    implements $BridgeObservationRequest_SkillsCopyWith<$Res> {
  _$BridgeObservationRequest_SkillsCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_Skills _self;
  final $Res Function(BridgeObservationRequest_Skills) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? workspaceId = null,}) {
  return _then(BridgeObservationRequest_Skills(
workspaceId: null == workspaceId ? _self.workspaceId : workspaceId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_ThreadModeCatalog extends BridgeObservationRequest {
  const BridgeObservationRequest_ThreadModeCatalog(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_ThreadModeCatalog);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.threadModeCatalog()';
}


}




/// @nodoc


class BridgeObservationRequest_SessionCosts extends BridgeObservationRequest {
  const BridgeObservationRequest_SessionCosts({required this.sessionId}): super._();


 final  String sessionId;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_SessionCostsCopyWith<BridgeObservationRequest_SessionCosts> get copyWith => _$BridgeObservationRequest_SessionCostsCopyWithImpl<BridgeObservationRequest_SessionCosts>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_SessionCosts&&(identical(other.sessionId, sessionId) || other.sessionId == sessionId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,sessionId);
}

@override
String toString() {
    return 'BridgeObservationRequest.sessionCosts(sessionId: $sessionId)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_SessionCostsCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_SessionCostsCopyWith(BridgeObservationRequest_SessionCosts value, $Res Function(BridgeObservationRequest_SessionCosts) _then) = _$BridgeObservationRequest_SessionCostsCopyWithImpl;
@useResult
$Res call({
 String sessionId
});




}
/// @nodoc
class _$BridgeObservationRequest_SessionCostsCopyWithImpl<$Res>
    implements $BridgeObservationRequest_SessionCostsCopyWith<$Res> {
  _$BridgeObservationRequest_SessionCostsCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_SessionCosts _self;
  final $Res Function(BridgeObservationRequest_SessionCosts) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? sessionId = null,}) {
  return _then(BridgeObservationRequest_SessionCosts(
sessionId: null == sessionId ? _self.sessionId : sessionId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_ChildInteractions extends BridgeObservationRequest {
  const BridgeObservationRequest_ChildInteractions({required this.hostThreadId}): super._();


 final  String hostThreadId;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationRequest_ChildInteractionsCopyWith<BridgeObservationRequest_ChildInteractions> get copyWith => _$BridgeObservationRequest_ChildInteractionsCopyWithImpl<BridgeObservationRequest_ChildInteractions>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_ChildInteractions&&(identical(other.hostThreadId, hostThreadId) || other.hostThreadId == hostThreadId));
}


@override
int get hashCode {
    return Object.hash(runtimeType,hostThreadId);
}

@override
String toString() {
    return 'BridgeObservationRequest.childInteractions(hostThreadId: $hostThreadId)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationRequest_ChildInteractionsCopyWith<$Res> implements $BridgeObservationRequestCopyWith<$Res> {
  factory $BridgeObservationRequest_ChildInteractionsCopyWith(BridgeObservationRequest_ChildInteractions value, $Res Function(BridgeObservationRequest_ChildInteractions) _then) = _$BridgeObservationRequest_ChildInteractionsCopyWithImpl;
@useResult
$Res call({
 String hostThreadId
});




}
/// @nodoc
class _$BridgeObservationRequest_ChildInteractionsCopyWithImpl<$Res>
    implements $BridgeObservationRequest_ChildInteractionsCopyWith<$Res> {
  _$BridgeObservationRequest_ChildInteractionsCopyWithImpl(this._self, this._then);

  final BridgeObservationRequest_ChildInteractions _self;
  final $Res Function(BridgeObservationRequest_ChildInteractions) _then;

/// Create a copy of BridgeObservationRequest
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? hostThreadId = null,}) {
  return _then(BridgeObservationRequest_ChildInteractions(
hostThreadId: null == hostThreadId ? _self.hostThreadId : hostThreadId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class BridgeObservationRequest_Updater extends BridgeObservationRequest {
  const BridgeObservationRequest_Updater(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_Updater);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.updater()';
}


}




/// @nodoc


class BridgeObservationRequest_Persistence extends BridgeObservationRequest {
  const BridgeObservationRequest_Persistence(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_Persistence);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.persistence()';
}


}




/// @nodoc


class BridgeObservationRequest_PersistenceQueue extends BridgeObservationRequest {
  const BridgeObservationRequest_PersistenceQueue(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_PersistenceQueue);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.persistenceQueue()';
}


}




/// @nodoc


class BridgeObservationRequest_AgentProfiles extends BridgeObservationRequest {
  const BridgeObservationRequest_AgentProfiles(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_AgentProfiles);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.agentProfiles()';
}


}




/// @nodoc


class BridgeObservationRequest_Bots extends BridgeObservationRequest {
  const BridgeObservationRequest_Bots(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationRequest_Bots);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeObservationRequest.bots()';
}


}




/// @nodoc
mixin _$BridgeObservationValue {

 Object get field0;



@override
bool operator ==(Object other) {
  final _this = this as BridgeObservationValue;
  return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue&&const DeepCollectionEquality().equals(other.field0, _this.field0));
}


@override
int get hashCode {
  final _this = this as BridgeObservationValue;
  return Object.hash(runtimeType,const DeepCollectionEquality().hash(_this.field0));
}

@override
String toString() {
  final _this = this as BridgeObservationValue;
  return 'BridgeObservationValue(field0: ${_this.field0})';
}


}

/// @nodoc
class $BridgeObservationValueCopyWith<$Res>  {
$BridgeObservationValueCopyWith(BridgeObservationValue _, $Res Function(BridgeObservationValue) __);
}


/// Adds pattern-matching-related methods to [BridgeObservationValue].
extension BridgeObservationValuePatterns on BridgeObservationValue {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeObservationValue_AgentStatistics value)?  agentStatistics,TResult Function( BridgeObservationValue_TokenSpeed value)?  tokenSpeed,TResult Function( BridgeObservationValue_RecoveryState value)?  recoveryState,TResult Function( BridgeObservationValue_ProjectDirectory value)?  projectDirectory,TResult Function( BridgeObservationValue_AgentDirectory value)?  agentDirectory,TResult Function( BridgeObservationValue_SessionAgents value)?  sessionAgents,TResult Function( BridgeObservationValue_SettingsConfig value)?  settingsConfig,TResult Function( BridgeObservationValue_ModelCatalog value)?  modelCatalog,TResult Function( BridgeObservationValue_McpCatalog value)?  mcpCatalog,TResult Function( BridgeObservationValue_ThreadMcp value)?  threadMcp,TResult Function( BridgeObservationValue_ThreadLsp value)?  threadLsp,TResult Function( BridgeObservationValue_Lsp value)?  lsp,TResult Function( BridgeObservationValue_Skills value)?  skills,TResult Function( BridgeObservationValue_ThreadModeCatalog value)?  threadModeCatalog,TResult Function( BridgeObservationValue_SessionCosts value)?  sessionCosts,TResult Function( BridgeObservationValue_ChildInteractions value)?  childInteractions,TResult Function( BridgeObservationValue_Updater value)?  updater,TResult Function( BridgeObservationValue_Persistence value)?  persistence,TResult Function( BridgeObservationValue_PersistenceQueue value)?  persistenceQueue,TResult Function( BridgeObservationValue_AgentProfiles value)?  agentProfiles,TResult Function( BridgeObservationValue_Bots value)?  bots,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeObservationValue_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that);case BridgeObservationValue_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that);case BridgeObservationValue_RecoveryState() when recoveryState != null:
return recoveryState(_that);case BridgeObservationValue_ProjectDirectory() when projectDirectory != null:
return projectDirectory(_that);case BridgeObservationValue_AgentDirectory() when agentDirectory != null:
return agentDirectory(_that);case BridgeObservationValue_SessionAgents() when sessionAgents != null:
return sessionAgents(_that);case BridgeObservationValue_SettingsConfig() when settingsConfig != null:
return settingsConfig(_that);case BridgeObservationValue_ModelCatalog() when modelCatalog != null:
return modelCatalog(_that);case BridgeObservationValue_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that);case BridgeObservationValue_ThreadMcp() when threadMcp != null:
return threadMcp(_that);case BridgeObservationValue_ThreadLsp() when threadLsp != null:
return threadLsp(_that);case BridgeObservationValue_Lsp() when lsp != null:
return lsp(_that);case BridgeObservationValue_Skills() when skills != null:
return skills(_that);case BridgeObservationValue_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog(_that);case BridgeObservationValue_SessionCosts() when sessionCosts != null:
return sessionCosts(_that);case BridgeObservationValue_ChildInteractions() when childInteractions != null:
return childInteractions(_that);case BridgeObservationValue_Updater() when updater != null:
return updater(_that);case BridgeObservationValue_Persistence() when persistence != null:
return persistence(_that);case BridgeObservationValue_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue(_that);case BridgeObservationValue_AgentProfiles() when agentProfiles != null:
return agentProfiles(_that);case BridgeObservationValue_Bots() when bots != null:
return bots(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeObservationValue_AgentStatistics value)  agentStatistics,required TResult Function( BridgeObservationValue_TokenSpeed value)  tokenSpeed,required TResult Function( BridgeObservationValue_RecoveryState value)  recoveryState,required TResult Function( BridgeObservationValue_ProjectDirectory value)  projectDirectory,required TResult Function( BridgeObservationValue_AgentDirectory value)  agentDirectory,required TResult Function( BridgeObservationValue_SessionAgents value)  sessionAgents,required TResult Function( BridgeObservationValue_SettingsConfig value)  settingsConfig,required TResult Function( BridgeObservationValue_ModelCatalog value)  modelCatalog,required TResult Function( BridgeObservationValue_McpCatalog value)  mcpCatalog,required TResult Function( BridgeObservationValue_ThreadMcp value)  threadMcp,required TResult Function( BridgeObservationValue_ThreadLsp value)  threadLsp,required TResult Function( BridgeObservationValue_Lsp value)  lsp,required TResult Function( BridgeObservationValue_Skills value)  skills,required TResult Function( BridgeObservationValue_ThreadModeCatalog value)  threadModeCatalog,required TResult Function( BridgeObservationValue_SessionCosts value)  sessionCosts,required TResult Function( BridgeObservationValue_ChildInteractions value)  childInteractions,required TResult Function( BridgeObservationValue_Updater value)  updater,required TResult Function( BridgeObservationValue_Persistence value)  persistence,required TResult Function( BridgeObservationValue_PersistenceQueue value)  persistenceQueue,required TResult Function( BridgeObservationValue_AgentProfiles value)  agentProfiles,required TResult Function( BridgeObservationValue_Bots value)  bots,}){
final _that = this;
switch (_that) {
case BridgeObservationValue_AgentStatistics():
return agentStatistics(_that);case BridgeObservationValue_TokenSpeed():
return tokenSpeed(_that);case BridgeObservationValue_RecoveryState():
return recoveryState(_that);case BridgeObservationValue_ProjectDirectory():
return projectDirectory(_that);case BridgeObservationValue_AgentDirectory():
return agentDirectory(_that);case BridgeObservationValue_SessionAgents():
return sessionAgents(_that);case BridgeObservationValue_SettingsConfig():
return settingsConfig(_that);case BridgeObservationValue_ModelCatalog():
return modelCatalog(_that);case BridgeObservationValue_McpCatalog():
return mcpCatalog(_that);case BridgeObservationValue_ThreadMcp():
return threadMcp(_that);case BridgeObservationValue_ThreadLsp():
return threadLsp(_that);case BridgeObservationValue_Lsp():
return lsp(_that);case BridgeObservationValue_Skills():
return skills(_that);case BridgeObservationValue_ThreadModeCatalog():
return threadModeCatalog(_that);case BridgeObservationValue_SessionCosts():
return sessionCosts(_that);case BridgeObservationValue_ChildInteractions():
return childInteractions(_that);case BridgeObservationValue_Updater():
return updater(_that);case BridgeObservationValue_Persistence():
return persistence(_that);case BridgeObservationValue_PersistenceQueue():
return persistenceQueue(_that);case BridgeObservationValue_AgentProfiles():
return agentProfiles(_that);case BridgeObservationValue_Bots():
return bots(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeObservationValue_AgentStatistics value)?  agentStatistics,TResult? Function( BridgeObservationValue_TokenSpeed value)?  tokenSpeed,TResult? Function( BridgeObservationValue_RecoveryState value)?  recoveryState,TResult? Function( BridgeObservationValue_ProjectDirectory value)?  projectDirectory,TResult? Function( BridgeObservationValue_AgentDirectory value)?  agentDirectory,TResult? Function( BridgeObservationValue_SessionAgents value)?  sessionAgents,TResult? Function( BridgeObservationValue_SettingsConfig value)?  settingsConfig,TResult? Function( BridgeObservationValue_ModelCatalog value)?  modelCatalog,TResult? Function( BridgeObservationValue_McpCatalog value)?  mcpCatalog,TResult? Function( BridgeObservationValue_ThreadMcp value)?  threadMcp,TResult? Function( BridgeObservationValue_ThreadLsp value)?  threadLsp,TResult? Function( BridgeObservationValue_Lsp value)?  lsp,TResult? Function( BridgeObservationValue_Skills value)?  skills,TResult? Function( BridgeObservationValue_ThreadModeCatalog value)?  threadModeCatalog,TResult? Function( BridgeObservationValue_SessionCosts value)?  sessionCosts,TResult? Function( BridgeObservationValue_ChildInteractions value)?  childInteractions,TResult? Function( BridgeObservationValue_Updater value)?  updater,TResult? Function( BridgeObservationValue_Persistence value)?  persistence,TResult? Function( BridgeObservationValue_PersistenceQueue value)?  persistenceQueue,TResult? Function( BridgeObservationValue_AgentProfiles value)?  agentProfiles,TResult? Function( BridgeObservationValue_Bots value)?  bots,}){
final _that = this;
switch (_that) {
case BridgeObservationValue_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that);case BridgeObservationValue_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that);case BridgeObservationValue_RecoveryState() when recoveryState != null:
return recoveryState(_that);case BridgeObservationValue_ProjectDirectory() when projectDirectory != null:
return projectDirectory(_that);case BridgeObservationValue_AgentDirectory() when agentDirectory != null:
return agentDirectory(_that);case BridgeObservationValue_SessionAgents() when sessionAgents != null:
return sessionAgents(_that);case BridgeObservationValue_SettingsConfig() when settingsConfig != null:
return settingsConfig(_that);case BridgeObservationValue_ModelCatalog() when modelCatalog != null:
return modelCatalog(_that);case BridgeObservationValue_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that);case BridgeObservationValue_ThreadMcp() when threadMcp != null:
return threadMcp(_that);case BridgeObservationValue_ThreadLsp() when threadLsp != null:
return threadLsp(_that);case BridgeObservationValue_Lsp() when lsp != null:
return lsp(_that);case BridgeObservationValue_Skills() when skills != null:
return skills(_that);case BridgeObservationValue_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog(_that);case BridgeObservationValue_SessionCosts() when sessionCosts != null:
return sessionCosts(_that);case BridgeObservationValue_ChildInteractions() when childInteractions != null:
return childInteractions(_that);case BridgeObservationValue_Updater() when updater != null:
return updater(_that);case BridgeObservationValue_Persistence() when persistence != null:
return persistence(_that);case BridgeObservationValue_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue(_that);case BridgeObservationValue_AgentProfiles() when agentProfiles != null:
return agentProfiles(_that);case BridgeObservationValue_Bots() when bots != null:
return bots(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( BridgeAgentStatisticsSnapshot field0)?  agentStatistics,TResult Function( BridgeTokenSpeedSnapshot field0)?  tokenSpeed,TResult Function( BridgeRecoveryStateSnapshot field0)?  recoveryState,TResult Function( BridgeProjectDirectoryState field0)?  projectDirectory,TResult Function( BridgeAgentDirectoryState field0)?  agentDirectory,TResult Function( BridgeSessionAgentsState field0)?  sessionAgents,TResult Function( BridgeSettingsConfigStateSnapshot field0)?  settingsConfig,TResult Function( BridgeModelCatalogStateSnapshot field0)?  modelCatalog,TResult Function( BridgeMcpCatalogSnapshot field0)?  mcpCatalog,TResult Function( BridgeThreadMcpStateSnapshot field0)?  threadMcp,TResult Function( BridgeThreadLspStateSnapshot field0)?  threadLsp,TResult Function( BridgeLspStateSnapshot field0)?  lsp,TResult Function( BridgeSkillsStateSnapshot field0)?  skills,TResult Function( BridgeThreadModeCatalogSnapshot field0)?  threadModeCatalog,TResult Function( BridgeSessionCostsSnapshot field0)?  sessionCosts,TResult Function( BridgeChildInteractionsState field0)?  childInteractions,TResult Function( BridgeUpdaterStateSnapshot field0)?  updater,TResult Function( BridgePersistenceStateSnapshot field0)?  persistence,TResult Function( BridgePersistenceQueueStateSnapshot field0)?  persistenceQueue,TResult Function( BridgeAgentProfilesStateSnapshot field0)?  agentProfiles,TResult Function( BridgeBotsStateSnapshot field0)?  bots,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeObservationValue_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that.field0);case BridgeObservationValue_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that.field0);case BridgeObservationValue_RecoveryState() when recoveryState != null:
return recoveryState(_that.field0);case BridgeObservationValue_ProjectDirectory() when projectDirectory != null:
return projectDirectory(_that.field0);case BridgeObservationValue_AgentDirectory() when agentDirectory != null:
return agentDirectory(_that.field0);case BridgeObservationValue_SessionAgents() when sessionAgents != null:
return sessionAgents(_that.field0);case BridgeObservationValue_SettingsConfig() when settingsConfig != null:
return settingsConfig(_that.field0);case BridgeObservationValue_ModelCatalog() when modelCatalog != null:
return modelCatalog(_that.field0);case BridgeObservationValue_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that.field0);case BridgeObservationValue_ThreadMcp() when threadMcp != null:
return threadMcp(_that.field0);case BridgeObservationValue_ThreadLsp() when threadLsp != null:
return threadLsp(_that.field0);case BridgeObservationValue_Lsp() when lsp != null:
return lsp(_that.field0);case BridgeObservationValue_Skills() when skills != null:
return skills(_that.field0);case BridgeObservationValue_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog(_that.field0);case BridgeObservationValue_SessionCosts() when sessionCosts != null:
return sessionCosts(_that.field0);case BridgeObservationValue_ChildInteractions() when childInteractions != null:
return childInteractions(_that.field0);case BridgeObservationValue_Updater() when updater != null:
return updater(_that.field0);case BridgeObservationValue_Persistence() when persistence != null:
return persistence(_that.field0);case BridgeObservationValue_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue(_that.field0);case BridgeObservationValue_AgentProfiles() when agentProfiles != null:
return agentProfiles(_that.field0);case BridgeObservationValue_Bots() when bots != null:
return bots(_that.field0);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( BridgeAgentStatisticsSnapshot field0)  agentStatistics,required TResult Function( BridgeTokenSpeedSnapshot field0)  tokenSpeed,required TResult Function( BridgeRecoveryStateSnapshot field0)  recoveryState,required TResult Function( BridgeProjectDirectoryState field0)  projectDirectory,required TResult Function( BridgeAgentDirectoryState field0)  agentDirectory,required TResult Function( BridgeSessionAgentsState field0)  sessionAgents,required TResult Function( BridgeSettingsConfigStateSnapshot field0)  settingsConfig,required TResult Function( BridgeModelCatalogStateSnapshot field0)  modelCatalog,required TResult Function( BridgeMcpCatalogSnapshot field0)  mcpCatalog,required TResult Function( BridgeThreadMcpStateSnapshot field0)  threadMcp,required TResult Function( BridgeThreadLspStateSnapshot field0)  threadLsp,required TResult Function( BridgeLspStateSnapshot field0)  lsp,required TResult Function( BridgeSkillsStateSnapshot field0)  skills,required TResult Function( BridgeThreadModeCatalogSnapshot field0)  threadModeCatalog,required TResult Function( BridgeSessionCostsSnapshot field0)  sessionCosts,required TResult Function( BridgeChildInteractionsState field0)  childInteractions,required TResult Function( BridgeUpdaterStateSnapshot field0)  updater,required TResult Function( BridgePersistenceStateSnapshot field0)  persistence,required TResult Function( BridgePersistenceQueueStateSnapshot field0)  persistenceQueue,required TResult Function( BridgeAgentProfilesStateSnapshot field0)  agentProfiles,required TResult Function( BridgeBotsStateSnapshot field0)  bots,}) {final _that = this;
switch (_that) {
case BridgeObservationValue_AgentStatistics():
return agentStatistics(_that.field0);case BridgeObservationValue_TokenSpeed():
return tokenSpeed(_that.field0);case BridgeObservationValue_RecoveryState():
return recoveryState(_that.field0);case BridgeObservationValue_ProjectDirectory():
return projectDirectory(_that.field0);case BridgeObservationValue_AgentDirectory():
return agentDirectory(_that.field0);case BridgeObservationValue_SessionAgents():
return sessionAgents(_that.field0);case BridgeObservationValue_SettingsConfig():
return settingsConfig(_that.field0);case BridgeObservationValue_ModelCatalog():
return modelCatalog(_that.field0);case BridgeObservationValue_McpCatalog():
return mcpCatalog(_that.field0);case BridgeObservationValue_ThreadMcp():
return threadMcp(_that.field0);case BridgeObservationValue_ThreadLsp():
return threadLsp(_that.field0);case BridgeObservationValue_Lsp():
return lsp(_that.field0);case BridgeObservationValue_Skills():
return skills(_that.field0);case BridgeObservationValue_ThreadModeCatalog():
return threadModeCatalog(_that.field0);case BridgeObservationValue_SessionCosts():
return sessionCosts(_that.field0);case BridgeObservationValue_ChildInteractions():
return childInteractions(_that.field0);case BridgeObservationValue_Updater():
return updater(_that.field0);case BridgeObservationValue_Persistence():
return persistence(_that.field0);case BridgeObservationValue_PersistenceQueue():
return persistenceQueue(_that.field0);case BridgeObservationValue_AgentProfiles():
return agentProfiles(_that.field0);case BridgeObservationValue_Bots():
return bots(_that.field0);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( BridgeAgentStatisticsSnapshot field0)?  agentStatistics,TResult? Function( BridgeTokenSpeedSnapshot field0)?  tokenSpeed,TResult? Function( BridgeRecoveryStateSnapshot field0)?  recoveryState,TResult? Function( BridgeProjectDirectoryState field0)?  projectDirectory,TResult? Function( BridgeAgentDirectoryState field0)?  agentDirectory,TResult? Function( BridgeSessionAgentsState field0)?  sessionAgents,TResult? Function( BridgeSettingsConfigStateSnapshot field0)?  settingsConfig,TResult? Function( BridgeModelCatalogStateSnapshot field0)?  modelCatalog,TResult? Function( BridgeMcpCatalogSnapshot field0)?  mcpCatalog,TResult? Function( BridgeThreadMcpStateSnapshot field0)?  threadMcp,TResult? Function( BridgeThreadLspStateSnapshot field0)?  threadLsp,TResult? Function( BridgeLspStateSnapshot field0)?  lsp,TResult? Function( BridgeSkillsStateSnapshot field0)?  skills,TResult? Function( BridgeThreadModeCatalogSnapshot field0)?  threadModeCatalog,TResult? Function( BridgeSessionCostsSnapshot field0)?  sessionCosts,TResult? Function( BridgeChildInteractionsState field0)?  childInteractions,TResult? Function( BridgeUpdaterStateSnapshot field0)?  updater,TResult? Function( BridgePersistenceStateSnapshot field0)?  persistence,TResult? Function( BridgePersistenceQueueStateSnapshot field0)?  persistenceQueue,TResult? Function( BridgeAgentProfilesStateSnapshot field0)?  agentProfiles,TResult? Function( BridgeBotsStateSnapshot field0)?  bots,}) {final _that = this;
switch (_that) {
case BridgeObservationValue_AgentStatistics() when agentStatistics != null:
return agentStatistics(_that.field0);case BridgeObservationValue_TokenSpeed() when tokenSpeed != null:
return tokenSpeed(_that.field0);case BridgeObservationValue_RecoveryState() when recoveryState != null:
return recoveryState(_that.field0);case BridgeObservationValue_ProjectDirectory() when projectDirectory != null:
return projectDirectory(_that.field0);case BridgeObservationValue_AgentDirectory() when agentDirectory != null:
return agentDirectory(_that.field0);case BridgeObservationValue_SessionAgents() when sessionAgents != null:
return sessionAgents(_that.field0);case BridgeObservationValue_SettingsConfig() when settingsConfig != null:
return settingsConfig(_that.field0);case BridgeObservationValue_ModelCatalog() when modelCatalog != null:
return modelCatalog(_that.field0);case BridgeObservationValue_McpCatalog() when mcpCatalog != null:
return mcpCatalog(_that.field0);case BridgeObservationValue_ThreadMcp() when threadMcp != null:
return threadMcp(_that.field0);case BridgeObservationValue_ThreadLsp() when threadLsp != null:
return threadLsp(_that.field0);case BridgeObservationValue_Lsp() when lsp != null:
return lsp(_that.field0);case BridgeObservationValue_Skills() when skills != null:
return skills(_that.field0);case BridgeObservationValue_ThreadModeCatalog() when threadModeCatalog != null:
return threadModeCatalog(_that.field0);case BridgeObservationValue_SessionCosts() when sessionCosts != null:
return sessionCosts(_that.field0);case BridgeObservationValue_ChildInteractions() when childInteractions != null:
return childInteractions(_that.field0);case BridgeObservationValue_Updater() when updater != null:
return updater(_that.field0);case BridgeObservationValue_Persistence() when persistence != null:
return persistence(_that.field0);case BridgeObservationValue_PersistenceQueue() when persistenceQueue != null:
return persistenceQueue(_that.field0);case BridgeObservationValue_AgentProfiles() when agentProfiles != null:
return agentProfiles(_that.field0);case BridgeObservationValue_Bots() when bots != null:
return bots(_that.field0);case _:
  return null;

}
}

}

/// @nodoc


class BridgeObservationValue_AgentStatistics extends BridgeObservationValue {
  const BridgeObservationValue_AgentStatistics(this.field0): super._();


@override final  BridgeAgentStatisticsSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_AgentStatisticsCopyWith<BridgeObservationValue_AgentStatistics> get copyWith => _$BridgeObservationValue_AgentStatisticsCopyWithImpl<BridgeObservationValue_AgentStatistics>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_AgentStatistics&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.agentStatistics(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_AgentStatisticsCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_AgentStatisticsCopyWith(BridgeObservationValue_AgentStatistics value, $Res Function(BridgeObservationValue_AgentStatistics) _then) = _$BridgeObservationValue_AgentStatisticsCopyWithImpl;
@useResult
$Res call({
 BridgeAgentStatisticsSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_AgentStatisticsCopyWithImpl<$Res>
    implements $BridgeObservationValue_AgentStatisticsCopyWith<$Res> {
  _$BridgeObservationValue_AgentStatisticsCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_AgentStatistics _self;
  final $Res Function(BridgeObservationValue_AgentStatistics) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_AgentStatistics(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAgentStatisticsSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_TokenSpeed extends BridgeObservationValue {
  const BridgeObservationValue_TokenSpeed(this.field0): super._();


@override final  BridgeTokenSpeedSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_TokenSpeedCopyWith<BridgeObservationValue_TokenSpeed> get copyWith => _$BridgeObservationValue_TokenSpeedCopyWithImpl<BridgeObservationValue_TokenSpeed>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_TokenSpeed&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.tokenSpeed(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_TokenSpeedCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_TokenSpeedCopyWith(BridgeObservationValue_TokenSpeed value, $Res Function(BridgeObservationValue_TokenSpeed) _then) = _$BridgeObservationValue_TokenSpeedCopyWithImpl;
@useResult
$Res call({
 BridgeTokenSpeedSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_TokenSpeedCopyWithImpl<$Res>
    implements $BridgeObservationValue_TokenSpeedCopyWith<$Res> {
  _$BridgeObservationValue_TokenSpeedCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_TokenSpeed _self;
  final $Res Function(BridgeObservationValue_TokenSpeed) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_TokenSpeed(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeTokenSpeedSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_RecoveryState extends BridgeObservationValue {
  const BridgeObservationValue_RecoveryState(this.field0): super._();


@override final  BridgeRecoveryStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_RecoveryStateCopyWith<BridgeObservationValue_RecoveryState> get copyWith => _$BridgeObservationValue_RecoveryStateCopyWithImpl<BridgeObservationValue_RecoveryState>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_RecoveryState&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.recoveryState(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_RecoveryStateCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_RecoveryStateCopyWith(BridgeObservationValue_RecoveryState value, $Res Function(BridgeObservationValue_RecoveryState) _then) = _$BridgeObservationValue_RecoveryStateCopyWithImpl;
@useResult
$Res call({
 BridgeRecoveryStateSnapshot field0
});


$BridgeRecoveryStateSnapshotCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeObservationValue_RecoveryStateCopyWithImpl<$Res>
    implements $BridgeObservationValue_RecoveryStateCopyWith<$Res> {
  _$BridgeObservationValue_RecoveryStateCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_RecoveryState _self;
  final $Res Function(BridgeObservationValue_RecoveryState) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_RecoveryState(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeRecoveryStateSnapshot,
  ));
}

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeRecoveryStateSnapshotCopyWith<$Res> get field0 {

  return $BridgeRecoveryStateSnapshotCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeObservationValue_ProjectDirectory extends BridgeObservationValue {
  const BridgeObservationValue_ProjectDirectory(this.field0): super._();


@override final  BridgeProjectDirectoryState field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_ProjectDirectoryCopyWith<BridgeObservationValue_ProjectDirectory> get copyWith => _$BridgeObservationValue_ProjectDirectoryCopyWithImpl<BridgeObservationValue_ProjectDirectory>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_ProjectDirectory&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.projectDirectory(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_ProjectDirectoryCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_ProjectDirectoryCopyWith(BridgeObservationValue_ProjectDirectory value, $Res Function(BridgeObservationValue_ProjectDirectory) _then) = _$BridgeObservationValue_ProjectDirectoryCopyWithImpl;
@useResult
$Res call({
 BridgeProjectDirectoryState field0
});


$BridgeProjectDirectoryStateCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeObservationValue_ProjectDirectoryCopyWithImpl<$Res>
    implements $BridgeObservationValue_ProjectDirectoryCopyWith<$Res> {
  _$BridgeObservationValue_ProjectDirectoryCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_ProjectDirectory _self;
  final $Res Function(BridgeObservationValue_ProjectDirectory) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_ProjectDirectory(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeProjectDirectoryState,
  ));
}

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeProjectDirectoryStateCopyWith<$Res> get field0 {

  return $BridgeProjectDirectoryStateCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeObservationValue_AgentDirectory extends BridgeObservationValue {
  const BridgeObservationValue_AgentDirectory(this.field0): super._();


@override final  BridgeAgentDirectoryState field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_AgentDirectoryCopyWith<BridgeObservationValue_AgentDirectory> get copyWith => _$BridgeObservationValue_AgentDirectoryCopyWithImpl<BridgeObservationValue_AgentDirectory>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_AgentDirectory&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.agentDirectory(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_AgentDirectoryCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_AgentDirectoryCopyWith(BridgeObservationValue_AgentDirectory value, $Res Function(BridgeObservationValue_AgentDirectory) _then) = _$BridgeObservationValue_AgentDirectoryCopyWithImpl;
@useResult
$Res call({
 BridgeAgentDirectoryState field0
});


$BridgeAgentDirectoryStateCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeObservationValue_AgentDirectoryCopyWithImpl<$Res>
    implements $BridgeObservationValue_AgentDirectoryCopyWith<$Res> {
  _$BridgeObservationValue_AgentDirectoryCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_AgentDirectory _self;
  final $Res Function(BridgeObservationValue_AgentDirectory) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_AgentDirectory(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAgentDirectoryState,
  ));
}

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeAgentDirectoryStateCopyWith<$Res> get field0 {

  return $BridgeAgentDirectoryStateCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeObservationValue_SessionAgents extends BridgeObservationValue {
  const BridgeObservationValue_SessionAgents(this.field0): super._();


@override final  BridgeSessionAgentsState field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_SessionAgentsCopyWith<BridgeObservationValue_SessionAgents> get copyWith => _$BridgeObservationValue_SessionAgentsCopyWithImpl<BridgeObservationValue_SessionAgents>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_SessionAgents&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.sessionAgents(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_SessionAgentsCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_SessionAgentsCopyWith(BridgeObservationValue_SessionAgents value, $Res Function(BridgeObservationValue_SessionAgents) _then) = _$BridgeObservationValue_SessionAgentsCopyWithImpl;
@useResult
$Res call({
 BridgeSessionAgentsState field0
});




}
/// @nodoc
class _$BridgeObservationValue_SessionAgentsCopyWithImpl<$Res>
    implements $BridgeObservationValue_SessionAgentsCopyWith<$Res> {
  _$BridgeObservationValue_SessionAgentsCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_SessionAgents _self;
  final $Res Function(BridgeObservationValue_SessionAgents) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_SessionAgents(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeSessionAgentsState,
  ));
}


}

/// @nodoc


class BridgeObservationValue_SettingsConfig extends BridgeObservationValue {
  const BridgeObservationValue_SettingsConfig(this.field0): super._();


@override final  BridgeSettingsConfigStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_SettingsConfigCopyWith<BridgeObservationValue_SettingsConfig> get copyWith => _$BridgeObservationValue_SettingsConfigCopyWithImpl<BridgeObservationValue_SettingsConfig>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_SettingsConfig&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.settingsConfig(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_SettingsConfigCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_SettingsConfigCopyWith(BridgeObservationValue_SettingsConfig value, $Res Function(BridgeObservationValue_SettingsConfig) _then) = _$BridgeObservationValue_SettingsConfigCopyWithImpl;
@useResult
$Res call({
 BridgeSettingsConfigStateSnapshot field0
});


$BridgeSettingsConfigStateSnapshotCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeObservationValue_SettingsConfigCopyWithImpl<$Res>
    implements $BridgeObservationValue_SettingsConfigCopyWith<$Res> {
  _$BridgeObservationValue_SettingsConfigCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_SettingsConfig _self;
  final $Res Function(BridgeObservationValue_SettingsConfig) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_SettingsConfig(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeSettingsConfigStateSnapshot,
  ));
}

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeSettingsConfigStateSnapshotCopyWith<$Res> get field0 {

  return $BridgeSettingsConfigStateSnapshotCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeObservationValue_ModelCatalog extends BridgeObservationValue {
  const BridgeObservationValue_ModelCatalog(this.field0): super._();


@override final  BridgeModelCatalogStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_ModelCatalogCopyWith<BridgeObservationValue_ModelCatalog> get copyWith => _$BridgeObservationValue_ModelCatalogCopyWithImpl<BridgeObservationValue_ModelCatalog>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_ModelCatalog&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.modelCatalog(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_ModelCatalogCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_ModelCatalogCopyWith(BridgeObservationValue_ModelCatalog value, $Res Function(BridgeObservationValue_ModelCatalog) _then) = _$BridgeObservationValue_ModelCatalogCopyWithImpl;
@useResult
$Res call({
 BridgeModelCatalogStateSnapshot field0
});


$BridgeModelCatalogStateSnapshotCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeObservationValue_ModelCatalogCopyWithImpl<$Res>
    implements $BridgeObservationValue_ModelCatalogCopyWith<$Res> {
  _$BridgeObservationValue_ModelCatalogCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_ModelCatalog _self;
  final $Res Function(BridgeObservationValue_ModelCatalog) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_ModelCatalog(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeModelCatalogStateSnapshot,
  ));
}

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeModelCatalogStateSnapshotCopyWith<$Res> get field0 {

  return $BridgeModelCatalogStateSnapshotCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeObservationValue_McpCatalog extends BridgeObservationValue {
  const BridgeObservationValue_McpCatalog(this.field0): super._();


@override final  BridgeMcpCatalogSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_McpCatalogCopyWith<BridgeObservationValue_McpCatalog> get copyWith => _$BridgeObservationValue_McpCatalogCopyWithImpl<BridgeObservationValue_McpCatalog>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_McpCatalog&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.mcpCatalog(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_McpCatalogCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_McpCatalogCopyWith(BridgeObservationValue_McpCatalog value, $Res Function(BridgeObservationValue_McpCatalog) _then) = _$BridgeObservationValue_McpCatalogCopyWithImpl;
@useResult
$Res call({
 BridgeMcpCatalogSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_McpCatalogCopyWithImpl<$Res>
    implements $BridgeObservationValue_McpCatalogCopyWith<$Res> {
  _$BridgeObservationValue_McpCatalogCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_McpCatalog _self;
  final $Res Function(BridgeObservationValue_McpCatalog) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_McpCatalog(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeMcpCatalogSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_ThreadMcp extends BridgeObservationValue {
  const BridgeObservationValue_ThreadMcp(this.field0): super._();


@override final  BridgeThreadMcpStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_ThreadMcpCopyWith<BridgeObservationValue_ThreadMcp> get copyWith => _$BridgeObservationValue_ThreadMcpCopyWithImpl<BridgeObservationValue_ThreadMcp>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_ThreadMcp&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.threadMcp(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_ThreadMcpCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_ThreadMcpCopyWith(BridgeObservationValue_ThreadMcp value, $Res Function(BridgeObservationValue_ThreadMcp) _then) = _$BridgeObservationValue_ThreadMcpCopyWithImpl;
@useResult
$Res call({
 BridgeThreadMcpStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_ThreadMcpCopyWithImpl<$Res>
    implements $BridgeObservationValue_ThreadMcpCopyWith<$Res> {
  _$BridgeObservationValue_ThreadMcpCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_ThreadMcp _self;
  final $Res Function(BridgeObservationValue_ThreadMcp) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_ThreadMcp(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeThreadMcpStateSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_ThreadLsp extends BridgeObservationValue {
  const BridgeObservationValue_ThreadLsp(this.field0): super._();


@override final  BridgeThreadLspStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_ThreadLspCopyWith<BridgeObservationValue_ThreadLsp> get copyWith => _$BridgeObservationValue_ThreadLspCopyWithImpl<BridgeObservationValue_ThreadLsp>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_ThreadLsp&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.threadLsp(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_ThreadLspCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_ThreadLspCopyWith(BridgeObservationValue_ThreadLsp value, $Res Function(BridgeObservationValue_ThreadLsp) _then) = _$BridgeObservationValue_ThreadLspCopyWithImpl;
@useResult
$Res call({
 BridgeThreadLspStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_ThreadLspCopyWithImpl<$Res>
    implements $BridgeObservationValue_ThreadLspCopyWith<$Res> {
  _$BridgeObservationValue_ThreadLspCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_ThreadLsp _self;
  final $Res Function(BridgeObservationValue_ThreadLsp) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_ThreadLsp(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeThreadLspStateSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_Lsp extends BridgeObservationValue {
  const BridgeObservationValue_Lsp(this.field0): super._();


@override final  BridgeLspStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_LspCopyWith<BridgeObservationValue_Lsp> get copyWith => _$BridgeObservationValue_LspCopyWithImpl<BridgeObservationValue_Lsp>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_Lsp&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.lsp(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_LspCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_LspCopyWith(BridgeObservationValue_Lsp value, $Res Function(BridgeObservationValue_Lsp) _then) = _$BridgeObservationValue_LspCopyWithImpl;
@useResult
$Res call({
 BridgeLspStateSnapshot field0
});


$BridgeLspStateSnapshotCopyWith<$Res> get field0;

}
/// @nodoc
class _$BridgeObservationValue_LspCopyWithImpl<$Res>
    implements $BridgeObservationValue_LspCopyWith<$Res> {
  _$BridgeObservationValue_LspCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_Lsp _self;
  final $Res Function(BridgeObservationValue_Lsp) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_Lsp(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeLspStateSnapshot,
  ));
}

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@override
@pragma('vm:prefer-inline')
$BridgeLspStateSnapshotCopyWith<$Res> get field0 {

  return $BridgeLspStateSnapshotCopyWith<$Res>(_self.field0, (value) {
    return _then(_self.copyWith(field0: value));
  });
}
}

/// @nodoc


class BridgeObservationValue_Skills extends BridgeObservationValue {
  const BridgeObservationValue_Skills(this.field0): super._();


@override final  BridgeSkillsStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_SkillsCopyWith<BridgeObservationValue_Skills> get copyWith => _$BridgeObservationValue_SkillsCopyWithImpl<BridgeObservationValue_Skills>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_Skills&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.skills(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_SkillsCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_SkillsCopyWith(BridgeObservationValue_Skills value, $Res Function(BridgeObservationValue_Skills) _then) = _$BridgeObservationValue_SkillsCopyWithImpl;
@useResult
$Res call({
 BridgeSkillsStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_SkillsCopyWithImpl<$Res>
    implements $BridgeObservationValue_SkillsCopyWith<$Res> {
  _$BridgeObservationValue_SkillsCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_Skills _self;
  final $Res Function(BridgeObservationValue_Skills) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_Skills(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeSkillsStateSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_ThreadModeCatalog extends BridgeObservationValue {
  const BridgeObservationValue_ThreadModeCatalog(this.field0): super._();


@override final  BridgeThreadModeCatalogSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_ThreadModeCatalogCopyWith<BridgeObservationValue_ThreadModeCatalog> get copyWith => _$BridgeObservationValue_ThreadModeCatalogCopyWithImpl<BridgeObservationValue_ThreadModeCatalog>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_ThreadModeCatalog&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.threadModeCatalog(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_ThreadModeCatalogCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_ThreadModeCatalogCopyWith(BridgeObservationValue_ThreadModeCatalog value, $Res Function(BridgeObservationValue_ThreadModeCatalog) _then) = _$BridgeObservationValue_ThreadModeCatalogCopyWithImpl;
@useResult
$Res call({
 BridgeThreadModeCatalogSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_ThreadModeCatalogCopyWithImpl<$Res>
    implements $BridgeObservationValue_ThreadModeCatalogCopyWith<$Res> {
  _$BridgeObservationValue_ThreadModeCatalogCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_ThreadModeCatalog _self;
  final $Res Function(BridgeObservationValue_ThreadModeCatalog) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_ThreadModeCatalog(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeThreadModeCatalogSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_SessionCosts extends BridgeObservationValue {
  const BridgeObservationValue_SessionCosts(this.field0): super._();


@override final  BridgeSessionCostsSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_SessionCostsCopyWith<BridgeObservationValue_SessionCosts> get copyWith => _$BridgeObservationValue_SessionCostsCopyWithImpl<BridgeObservationValue_SessionCosts>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_SessionCosts&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.sessionCosts(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_SessionCostsCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_SessionCostsCopyWith(BridgeObservationValue_SessionCosts value, $Res Function(BridgeObservationValue_SessionCosts) _then) = _$BridgeObservationValue_SessionCostsCopyWithImpl;
@useResult
$Res call({
 BridgeSessionCostsSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_SessionCostsCopyWithImpl<$Res>
    implements $BridgeObservationValue_SessionCostsCopyWith<$Res> {
  _$BridgeObservationValue_SessionCostsCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_SessionCosts _self;
  final $Res Function(BridgeObservationValue_SessionCosts) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_SessionCosts(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeSessionCostsSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_ChildInteractions extends BridgeObservationValue {
  const BridgeObservationValue_ChildInteractions(this.field0): super._();


@override final  BridgeChildInteractionsState field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_ChildInteractionsCopyWith<BridgeObservationValue_ChildInteractions> get copyWith => _$BridgeObservationValue_ChildInteractionsCopyWithImpl<BridgeObservationValue_ChildInteractions>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_ChildInteractions&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.childInteractions(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_ChildInteractionsCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_ChildInteractionsCopyWith(BridgeObservationValue_ChildInteractions value, $Res Function(BridgeObservationValue_ChildInteractions) _then) = _$BridgeObservationValue_ChildInteractionsCopyWithImpl;
@useResult
$Res call({
 BridgeChildInteractionsState field0
});




}
/// @nodoc
class _$BridgeObservationValue_ChildInteractionsCopyWithImpl<$Res>
    implements $BridgeObservationValue_ChildInteractionsCopyWith<$Res> {
  _$BridgeObservationValue_ChildInteractionsCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_ChildInteractions _self;
  final $Res Function(BridgeObservationValue_ChildInteractions) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_ChildInteractions(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeChildInteractionsState,
  ));
}


}

/// @nodoc


class BridgeObservationValue_Updater extends BridgeObservationValue {
  const BridgeObservationValue_Updater(this.field0): super._();


@override final  BridgeUpdaterStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_UpdaterCopyWith<BridgeObservationValue_Updater> get copyWith => _$BridgeObservationValue_UpdaterCopyWithImpl<BridgeObservationValue_Updater>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_Updater&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.updater(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_UpdaterCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_UpdaterCopyWith(BridgeObservationValue_Updater value, $Res Function(BridgeObservationValue_Updater) _then) = _$BridgeObservationValue_UpdaterCopyWithImpl;
@useResult
$Res call({
 BridgeUpdaterStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_UpdaterCopyWithImpl<$Res>
    implements $BridgeObservationValue_UpdaterCopyWith<$Res> {
  _$BridgeObservationValue_UpdaterCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_Updater _self;
  final $Res Function(BridgeObservationValue_Updater) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_Updater(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeUpdaterStateSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_Persistence extends BridgeObservationValue {
  const BridgeObservationValue_Persistence(this.field0): super._();


@override final  BridgePersistenceStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_PersistenceCopyWith<BridgeObservationValue_Persistence> get copyWith => _$BridgeObservationValue_PersistenceCopyWithImpl<BridgeObservationValue_Persistence>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_Persistence&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.persistence(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_PersistenceCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_PersistenceCopyWith(BridgeObservationValue_Persistence value, $Res Function(BridgeObservationValue_Persistence) _then) = _$BridgeObservationValue_PersistenceCopyWithImpl;
@useResult
$Res call({
 BridgePersistenceStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_PersistenceCopyWithImpl<$Res>
    implements $BridgeObservationValue_PersistenceCopyWith<$Res> {
  _$BridgeObservationValue_PersistenceCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_Persistence _self;
  final $Res Function(BridgeObservationValue_Persistence) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_Persistence(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgePersistenceStateSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_PersistenceQueue extends BridgeObservationValue {
  const BridgeObservationValue_PersistenceQueue(this.field0): super._();


@override final  BridgePersistenceQueueStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_PersistenceQueueCopyWith<BridgeObservationValue_PersistenceQueue> get copyWith => _$BridgeObservationValue_PersistenceQueueCopyWithImpl<BridgeObservationValue_PersistenceQueue>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_PersistenceQueue&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.persistenceQueue(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_PersistenceQueueCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_PersistenceQueueCopyWith(BridgeObservationValue_PersistenceQueue value, $Res Function(BridgeObservationValue_PersistenceQueue) _then) = _$BridgeObservationValue_PersistenceQueueCopyWithImpl;
@useResult
$Res call({
 BridgePersistenceQueueStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_PersistenceQueueCopyWithImpl<$Res>
    implements $BridgeObservationValue_PersistenceQueueCopyWith<$Res> {
  _$BridgeObservationValue_PersistenceQueueCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_PersistenceQueue _self;
  final $Res Function(BridgeObservationValue_PersistenceQueue) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_PersistenceQueue(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgePersistenceQueueStateSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_AgentProfiles extends BridgeObservationValue {
  const BridgeObservationValue_AgentProfiles(this.field0): super._();


@override final  BridgeAgentProfilesStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_AgentProfilesCopyWith<BridgeObservationValue_AgentProfiles> get copyWith => _$BridgeObservationValue_AgentProfilesCopyWithImpl<BridgeObservationValue_AgentProfiles>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_AgentProfiles&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.agentProfiles(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_AgentProfilesCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_AgentProfilesCopyWith(BridgeObservationValue_AgentProfiles value, $Res Function(BridgeObservationValue_AgentProfiles) _then) = _$BridgeObservationValue_AgentProfilesCopyWithImpl;
@useResult
$Res call({
 BridgeAgentProfilesStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_AgentProfilesCopyWithImpl<$Res>
    implements $BridgeObservationValue_AgentProfilesCopyWith<$Res> {
  _$BridgeObservationValue_AgentProfilesCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_AgentProfiles _self;
  final $Res Function(BridgeObservationValue_AgentProfiles) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_AgentProfiles(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeAgentProfilesStateSnapshot,
  ));
}


}

/// @nodoc


class BridgeObservationValue_Bots extends BridgeObservationValue {
  const BridgeObservationValue_Bots(this.field0): super._();


@override final  BridgeBotsStateSnapshot field0;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeObservationValue_BotsCopyWith<BridgeObservationValue_Bots> get copyWith => _$BridgeObservationValue_BotsCopyWithImpl<BridgeObservationValue_Bots>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeObservationValue_Bots&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode {
    return Object.hash(runtimeType,field0);
}

@override
String toString() {
    return 'BridgeObservationValue.bots(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $BridgeObservationValue_BotsCopyWith<$Res> implements $BridgeObservationValueCopyWith<$Res> {
  factory $BridgeObservationValue_BotsCopyWith(BridgeObservationValue_Bots value, $Res Function(BridgeObservationValue_Bots) _then) = _$BridgeObservationValue_BotsCopyWithImpl;
@useResult
$Res call({
 BridgeBotsStateSnapshot field0
});




}
/// @nodoc
class _$BridgeObservationValue_BotsCopyWithImpl<$Res>
    implements $BridgeObservationValue_BotsCopyWith<$Res> {
  _$BridgeObservationValue_BotsCopyWithImpl(this._self, this._then);

  final BridgeObservationValue_Bots _self;
  final $Res Function(BridgeObservationValue_Bots) _then;

/// Create a copy of BridgeObservationValue
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(BridgeObservationValue_Bots(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as BridgeBotsStateSnapshot,
  ));
}


}

// dart format on
