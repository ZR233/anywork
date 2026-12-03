import 'package:material_ui/material_ui.dart';

typedef StudioMarkdownLinkPredicate = bool Function(String url);
typedef StudioMarkdownLinkHandler = void Function(
  BuildContext context,
  String url,
);
typedef StudioMarkdownImageBuilder = Widget Function(
  BuildContext context,
  String url,
);

bool _neverSafeLink(String _) => false;
void _ignoreLink(BuildContext _, String _) {}
Widget _plainTextImage(BuildContext _, String url) => Text(url);

/// Ambient interaction policy for [StudioMarkdown].
///
/// Centralizes link validation, link launch handling, and controlled image
/// rendering so features inherit consistent safety boundaries without prop
/// drilling across widgets.
@immutable
class StudioMarkdownPolicy {
  const StudioMarkdownPolicy({
    required this.isSafeLink,
    required this.onLink,
    required this.imageBuilder,
  });

  const StudioMarkdownPolicy.readOnly({
    StudioMarkdownImageBuilder? imageBuilder,
  }) : isSafeLink = _neverSafeLink,
       onLink = _ignoreLink,
       imageBuilder = imageBuilder ?? _plainTextImage;

  final StudioMarkdownLinkPredicate isSafeLink;
  final StudioMarkdownLinkHandler onLink;
  final StudioMarkdownImageBuilder imageBuilder;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StudioMarkdownPolicy &&
          other.isSafeLink == isSafeLink &&
          other.onLink == onLink &&
          other.imageBuilder == imageBuilder;

  @override
  int get hashCode => Object.hash(isSafeLink, onLink, imageBuilder);
}

/// Provides the enclosing [StudioMarkdownPolicy] to descendant [StudioMarkdown]
/// widgets.
class StudioMarkdownScope extends InheritedWidget {
  const StudioMarkdownScope({
    super.key,
    required this.policy,
    required super.child,
  });

  StudioMarkdownScope.readOnly({
    super.key,
    StudioMarkdownImageBuilder? imageBuilder,
    required super.child,
  }) : policy = StudioMarkdownPolicy.readOnly(imageBuilder: imageBuilder);

  final StudioMarkdownPolicy policy;

  static StudioMarkdownPolicy of(BuildContext context) {
    final scope = context
        .dependOnInheritedWidgetOfExactType<StudioMarkdownScope>();
    return scope?.policy ?? const StudioMarkdownPolicy.readOnly();
  }

  @override
  bool updateShouldNotify(StudioMarkdownScope oldWidget) =>
      policy != oldWidget.policy;
}
