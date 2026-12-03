// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint, type=warning, deprecated_member_use, deprecated_member_use_from_same_package
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'attachment.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$BridgeAttachmentStorage {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAttachmentStorage);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAttachmentStorage()';
}


}

/// @nodoc
class $BridgeAttachmentStorageCopyWith<$Res>  {
$BridgeAttachmentStorageCopyWith(BridgeAttachmentStorage _, $Res Function(BridgeAttachmentStorage) __);
}


/// Adds pattern-matching-related methods to [BridgeAttachmentStorage].
extension BridgeAttachmentStoragePatterns on BridgeAttachmentStorage {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeAttachmentStorage_Snapshot value)?  snapshot,TResult Function( BridgeAttachmentStorage_Location value)?  location,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeAttachmentStorage_Snapshot() when snapshot != null:
return snapshot(_that);case BridgeAttachmentStorage_Location() when location != null:
return location(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeAttachmentStorage_Snapshot value)  snapshot,required TResult Function( BridgeAttachmentStorage_Location value)  location,}){
final _that = this;
switch (_that) {
case BridgeAttachmentStorage_Snapshot():
return snapshot(_that);case BridgeAttachmentStorage_Location():
return location(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeAttachmentStorage_Snapshot value)?  snapshot,TResult? Function( BridgeAttachmentStorage_Location value)?  location,}){
final _that = this;
switch (_that) {
case BridgeAttachmentStorage_Snapshot() when snapshot != null:
return snapshot(_that);case BridgeAttachmentStorage_Location() when location != null:
return location(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  snapshot,TResult Function( BridgeAttachmentDomain domain,  bool hasPreview)?  location,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeAttachmentStorage_Snapshot() when snapshot != null:
return snapshot();case BridgeAttachmentStorage_Location() when location != null:
return location(_that.domain,_that.hasPreview);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  snapshot,required TResult Function( BridgeAttachmentDomain domain,  bool hasPreview)  location,}) {final _that = this;
switch (_that) {
case BridgeAttachmentStorage_Snapshot():
return snapshot();case BridgeAttachmentStorage_Location():
return location(_that.domain,_that.hasPreview);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  snapshot,TResult? Function( BridgeAttachmentDomain domain,  bool hasPreview)?  location,}) {final _that = this;
switch (_that) {
case BridgeAttachmentStorage_Snapshot() when snapshot != null:
return snapshot();case BridgeAttachmentStorage_Location() when location != null:
return location(_that.domain,_that.hasPreview);case _:
  return null;

}
}

}

/// @nodoc


class BridgeAttachmentStorage_Snapshot extends BridgeAttachmentStorage {
  const BridgeAttachmentStorage_Snapshot(): super._();







@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAttachmentStorage_Snapshot);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeAttachmentStorage.snapshot()';
}


}




/// @nodoc


class BridgeAttachmentStorage_Location extends BridgeAttachmentStorage {
  const BridgeAttachmentStorage_Location({required this.domain, required this.hasPreview}): super._();


 final  BridgeAttachmentDomain domain;
 final  bool hasPreview;

/// Create a copy of BridgeAttachmentStorage
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeAttachmentStorage_LocationCopyWith<BridgeAttachmentStorage_Location> get copyWith => _$BridgeAttachmentStorage_LocationCopyWithImpl<BridgeAttachmentStorage_Location>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeAttachmentStorage_Location&&(identical(other.domain, domain) || other.domain == domain)&&(identical(other.hasPreview, hasPreview) || other.hasPreview == hasPreview));
}


@override
int get hashCode {
    return Object.hash(runtimeType,domain,hasPreview);
}

@override
String toString() {
    return 'BridgeAttachmentStorage.location(domain: $domain, hasPreview: $hasPreview)';
}


}

/// @nodoc
abstract mixin class $BridgeAttachmentStorage_LocationCopyWith<$Res> implements $BridgeAttachmentStorageCopyWith<$Res> {
  factory $BridgeAttachmentStorage_LocationCopyWith(BridgeAttachmentStorage_Location value, $Res Function(BridgeAttachmentStorage_Location) _then) = _$BridgeAttachmentStorage_LocationCopyWithImpl;
@useResult
$Res call({
 BridgeAttachmentDomain domain, bool hasPreview
});




}
/// @nodoc
class _$BridgeAttachmentStorage_LocationCopyWithImpl<$Res>
    implements $BridgeAttachmentStorage_LocationCopyWith<$Res> {
  _$BridgeAttachmentStorage_LocationCopyWithImpl(this._self, this._then);

  final BridgeAttachmentStorage_Location _self;
  final $Res Function(BridgeAttachmentStorage_Location) _then;

/// Create a copy of BridgeAttachmentStorage
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? domain = null,Object? hasPreview = null,}) {
  return _then(BridgeAttachmentStorage_Location(
domain: null == domain ? _self.domain : domain // ignore: cast_nullable_to_non_nullable
as BridgeAttachmentDomain,hasPreview: null == hasPreview ? _self.hasPreview : hasPreview // ignore: cast_nullable_to_non_nullable
as bool,
  ));
}


}

/// @nodoc
mixin _$BridgeComposerAttachmentSource {





@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeComposerAttachmentSource);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
    return 'BridgeComposerAttachmentSource()';
}


}

/// @nodoc
class $BridgeComposerAttachmentSourceCopyWith<$Res>  {
$BridgeComposerAttachmentSourceCopyWith(BridgeComposerAttachmentSource _, $Res Function(BridgeComposerAttachmentSource) __);
}


/// Adds pattern-matching-related methods to [BridgeComposerAttachmentSource].
extension BridgeComposerAttachmentSourcePatterns on BridgeComposerAttachmentSource {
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

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( BridgeComposerAttachmentSource_LocalFile value)?  localFile,TResult Function( BridgeComposerAttachmentSource_Bytes value)?  bytes,TResult Function( BridgeComposerAttachmentSource_RemoteUrl value)?  remoteUrl,required TResult orElse(),}){
final _that = this;
switch (_that) {
case BridgeComposerAttachmentSource_LocalFile() when localFile != null:
return localFile(_that);case BridgeComposerAttachmentSource_Bytes() when bytes != null:
return bytes(_that);case BridgeComposerAttachmentSource_RemoteUrl() when remoteUrl != null:
return remoteUrl(_that);case _:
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

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( BridgeComposerAttachmentSource_LocalFile value)  localFile,required TResult Function( BridgeComposerAttachmentSource_Bytes value)  bytes,required TResult Function( BridgeComposerAttachmentSource_RemoteUrl value)  remoteUrl,}){
final _that = this;
switch (_that) {
case BridgeComposerAttachmentSource_LocalFile():
return localFile(_that);case BridgeComposerAttachmentSource_Bytes():
return bytes(_that);case BridgeComposerAttachmentSource_RemoteUrl():
return remoteUrl(_that);}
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

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( BridgeComposerAttachmentSource_LocalFile value)?  localFile,TResult? Function( BridgeComposerAttachmentSource_Bytes value)?  bytes,TResult? Function( BridgeComposerAttachmentSource_RemoteUrl value)?  remoteUrl,}){
final _that = this;
switch (_that) {
case BridgeComposerAttachmentSource_LocalFile() when localFile != null:
return localFile(_that);case BridgeComposerAttachmentSource_Bytes() when bytes != null:
return bytes(_that);case BridgeComposerAttachmentSource_RemoteUrl() when remoteUrl != null:
return remoteUrl(_that);case _:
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

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( String path,  Uint8List? securityBookmark)?  localFile,TResult Function( String filename,  Uint8List bytes)?  bytes,TResult Function( String url,  String? filename)?  remoteUrl,required TResult orElse(),}) {final _that = this;
switch (_that) {
case BridgeComposerAttachmentSource_LocalFile() when localFile != null:
return localFile(_that.path,_that.securityBookmark);case BridgeComposerAttachmentSource_Bytes() when bytes != null:
return bytes(_that.filename,_that.bytes);case BridgeComposerAttachmentSource_RemoteUrl() when remoteUrl != null:
return remoteUrl(_that.url,_that.filename);case _:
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

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( String path,  Uint8List? securityBookmark)  localFile,required TResult Function( String filename,  Uint8List bytes)  bytes,required TResult Function( String url,  String? filename)  remoteUrl,}) {final _that = this;
switch (_that) {
case BridgeComposerAttachmentSource_LocalFile():
return localFile(_that.path,_that.securityBookmark);case BridgeComposerAttachmentSource_Bytes():
return bytes(_that.filename,_that.bytes);case BridgeComposerAttachmentSource_RemoteUrl():
return remoteUrl(_that.url,_that.filename);}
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

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( String path,  Uint8List? securityBookmark)?  localFile,TResult? Function( String filename,  Uint8List bytes)?  bytes,TResult? Function( String url,  String? filename)?  remoteUrl,}) {final _that = this;
switch (_that) {
case BridgeComposerAttachmentSource_LocalFile() when localFile != null:
return localFile(_that.path,_that.securityBookmark);case BridgeComposerAttachmentSource_Bytes() when bytes != null:
return bytes(_that.filename,_that.bytes);case BridgeComposerAttachmentSource_RemoteUrl() when remoteUrl != null:
return remoteUrl(_that.url,_that.filename);case _:
  return null;

}
}

}

/// @nodoc


class BridgeComposerAttachmentSource_LocalFile extends BridgeComposerAttachmentSource {
  const BridgeComposerAttachmentSource_LocalFile({required this.path, this.securityBookmark}): super._();


 final  String path;
 final  Uint8List? securityBookmark;

/// Create a copy of BridgeComposerAttachmentSource
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeComposerAttachmentSource_LocalFileCopyWith<BridgeComposerAttachmentSource_LocalFile> get copyWith => _$BridgeComposerAttachmentSource_LocalFileCopyWithImpl<BridgeComposerAttachmentSource_LocalFile>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeComposerAttachmentSource_LocalFile&&(identical(other.path, path) || other.path == path)&&const DeepCollectionEquality().equals(other.securityBookmark, securityBookmark));
}


@override
int get hashCode {
    return Object.hash(runtimeType,path,const DeepCollectionEquality().hash(securityBookmark));
}

@override
String toString() {
    return 'BridgeComposerAttachmentSource.localFile(path: $path, securityBookmark: $securityBookmark)';
}


}

/// @nodoc
abstract mixin class $BridgeComposerAttachmentSource_LocalFileCopyWith<$Res> implements $BridgeComposerAttachmentSourceCopyWith<$Res> {
  factory $BridgeComposerAttachmentSource_LocalFileCopyWith(BridgeComposerAttachmentSource_LocalFile value, $Res Function(BridgeComposerAttachmentSource_LocalFile) _then) = _$BridgeComposerAttachmentSource_LocalFileCopyWithImpl;
@useResult
$Res call({
 String path, Uint8List? securityBookmark
});




}
/// @nodoc
class _$BridgeComposerAttachmentSource_LocalFileCopyWithImpl<$Res>
    implements $BridgeComposerAttachmentSource_LocalFileCopyWith<$Res> {
  _$BridgeComposerAttachmentSource_LocalFileCopyWithImpl(this._self, this._then);

  final BridgeComposerAttachmentSource_LocalFile _self;
  final $Res Function(BridgeComposerAttachmentSource_LocalFile) _then;

/// Create a copy of BridgeComposerAttachmentSource
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? path = null,Object? securityBookmark = freezed,}) {
  return _then(BridgeComposerAttachmentSource_LocalFile(
path: null == path ? _self.path : path // ignore: cast_nullable_to_non_nullable
as String,securityBookmark: freezed == securityBookmark ? _self.securityBookmark : securityBookmark // ignore: cast_nullable_to_non_nullable
as Uint8List?,
  ));
}


}

/// @nodoc


class BridgeComposerAttachmentSource_Bytes extends BridgeComposerAttachmentSource {
  const BridgeComposerAttachmentSource_Bytes({required this.filename, required this.bytes}): super._();


 final  String filename;
 final  Uint8List bytes;

/// Create a copy of BridgeComposerAttachmentSource
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeComposerAttachmentSource_BytesCopyWith<BridgeComposerAttachmentSource_Bytes> get copyWith => _$BridgeComposerAttachmentSource_BytesCopyWithImpl<BridgeComposerAttachmentSource_Bytes>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeComposerAttachmentSource_Bytes&&(identical(other.filename, filename) || other.filename == filename)&&const DeepCollectionEquality().equals(other.bytes, bytes));
}


@override
int get hashCode {
    return Object.hash(runtimeType,filename,const DeepCollectionEquality().hash(bytes));
}

@override
String toString() {
    return 'BridgeComposerAttachmentSource.bytes(filename: $filename, bytes: $bytes)';
}


}

/// @nodoc
abstract mixin class $BridgeComposerAttachmentSource_BytesCopyWith<$Res> implements $BridgeComposerAttachmentSourceCopyWith<$Res> {
  factory $BridgeComposerAttachmentSource_BytesCopyWith(BridgeComposerAttachmentSource_Bytes value, $Res Function(BridgeComposerAttachmentSource_Bytes) _then) = _$BridgeComposerAttachmentSource_BytesCopyWithImpl;
@useResult
$Res call({
 String filename, Uint8List bytes
});




}
/// @nodoc
class _$BridgeComposerAttachmentSource_BytesCopyWithImpl<$Res>
    implements $BridgeComposerAttachmentSource_BytesCopyWith<$Res> {
  _$BridgeComposerAttachmentSource_BytesCopyWithImpl(this._self, this._then);

  final BridgeComposerAttachmentSource_Bytes _self;
  final $Res Function(BridgeComposerAttachmentSource_Bytes) _then;

/// Create a copy of BridgeComposerAttachmentSource
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? filename = null,Object? bytes = null,}) {
  return _then(BridgeComposerAttachmentSource_Bytes(
filename: null == filename ? _self.filename : filename // ignore: cast_nullable_to_non_nullable
as String,bytes: null == bytes ? _self.bytes : bytes // ignore: cast_nullable_to_non_nullable
as Uint8List,
  ));
}


}

/// @nodoc


class BridgeComposerAttachmentSource_RemoteUrl extends BridgeComposerAttachmentSource {
  const BridgeComposerAttachmentSource_RemoteUrl({required this.url, this.filename}): super._();


 final  String url;
 final  String? filename;

/// Create a copy of BridgeComposerAttachmentSource
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$BridgeComposerAttachmentSource_RemoteUrlCopyWith<BridgeComposerAttachmentSource_RemoteUrl> get copyWith => _$BridgeComposerAttachmentSource_RemoteUrlCopyWithImpl<BridgeComposerAttachmentSource_RemoteUrl>(this, _$identity);



@override
bool operator ==(Object other) {
    return identical(this, other) || (other.runtimeType == runtimeType&&other is BridgeComposerAttachmentSource_RemoteUrl&&(identical(other.url, url) || other.url == url)&&(identical(other.filename, filename) || other.filename == filename));
}


@override
int get hashCode {
    return Object.hash(runtimeType,url,filename);
}

@override
String toString() {
    return 'BridgeComposerAttachmentSource.remoteUrl(url: $url, filename: $filename)';
}


}

/// @nodoc
abstract mixin class $BridgeComposerAttachmentSource_RemoteUrlCopyWith<$Res> implements $BridgeComposerAttachmentSourceCopyWith<$Res> {
  factory $BridgeComposerAttachmentSource_RemoteUrlCopyWith(BridgeComposerAttachmentSource_RemoteUrl value, $Res Function(BridgeComposerAttachmentSource_RemoteUrl) _then) = _$BridgeComposerAttachmentSource_RemoteUrlCopyWithImpl;
@useResult
$Res call({
 String url, String? filename
});




}
/// @nodoc
class _$BridgeComposerAttachmentSource_RemoteUrlCopyWithImpl<$Res>
    implements $BridgeComposerAttachmentSource_RemoteUrlCopyWith<$Res> {
  _$BridgeComposerAttachmentSource_RemoteUrlCopyWithImpl(this._self, this._then);

  final BridgeComposerAttachmentSource_RemoteUrl _self;
  final $Res Function(BridgeComposerAttachmentSource_RemoteUrl) _then;

/// Create a copy of BridgeComposerAttachmentSource
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? url = null,Object? filename = freezed,}) {
  return _then(BridgeComposerAttachmentSource_RemoteUrl(
url: null == url ? _self.url : url // ignore: cast_nullable_to_non_nullable
as String,filename: freezed == filename ? _self.filename : filename // ignore: cast_nullable_to_non_nullable
as String?,
  ));
}


}

// dart format on
