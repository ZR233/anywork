import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';
import '../l10n/studio_l10n.dart';
import 'studio_badges.dart';

/// Scope and execution are independent. A host service can be inherited by SSH.
enum ResourceLabel {
  builtin(Colors.deepPurple),
  project(Colors.blue),
  user(Colors.teal),
  external(null),
  host(null),
  remote(Colors.indigo);

  const ResourceLabel(this.color);
  final MaterialColor? color;

  static ResourceLabel? fromSkill(String? source) => switch (source) {
    'system' => builtin,
    'project' => project,
    'user' => user,
    'external' => external,
    _ => null,
  };

  static List<ResourceLabel> skill(String? source) => [?fromSkill(source)];

  static List<ResourceLabel> mcp(
    McpEffectiveSource? source,
    McpExecutionLocation? location,
  ) => [
    if (source == McpEffectiveSource.hostBuiltin ||
        source == McpEffectiveSource.inheritedHostBuiltin ||
        source == McpEffectiveSource.sshOverrideBuiltin)
      builtin,
    if (location != null)
      switch (location) {
        HostLocalMcpExecutionLocation() ||
        HostRemoteStreamableHttpMcpExecutionLocation() => host,
        SshRemoteMcpExecutionLocation() ||
        SshRemoteStreamableHttpMcpExecutionLocation() => remote,
      },
  ];

  String text(BuildContext context) => switch (this) {
    builtin => context.l10n.mcpBuiltin,
    project => context.l10n.resourceProject,
    user => context.l10n.resourceUser,
    external => context.l10n.resourceExternal,
    host => context.l10n.resourceHost,
    remote => context.l10n.resourceRemote,
  };

  Widget badge(BuildContext context) {
    final scheme = context.colors;
    final dark = scheme.brightness == Brightness.dark;
    final accent = color;
    return StudioCompactChip(
      label: text(context),
      inlineColors: (
        background: accent == null
            ? scheme.surfaceContainerHighest
            : Color.alphaBlend(
                accent.shade400.withValues(alpha: dark ? .20 : .11),
                scheme.surface,
              ),
        foreground: accent == null
            ? scheme.onSurfaceVariant
            : dark
            ? accent.shade100
            : accent.shade900,
      ),
    );
  }
}

class ResourceTitle extends StatelessWidget {
  const ResourceTitle(this.name, {required this.labels, this.style, super.key});

  final String name;
  final List<ResourceLabel> labels;
  final TextStyle? style;

  @override
  Widget build(BuildContext context) {
    final title = Text(
      name,
      style: style,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
    );
    if (labels.isEmpty) return title;
    return Wrap(
      spacing: 6,
      runSpacing: 3,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [title, for (final label in labels) label.badge(context)],
    );
  }
}
