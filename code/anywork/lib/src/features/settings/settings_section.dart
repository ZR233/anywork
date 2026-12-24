enum SettingsScope { global, project }

/// The route-controlled settings section, in the existing navigation order.
enum SettingsSection {
  accounts,
  instructions,
  workModes,
  skills,
  agents,
  mcp,
  lsp,
  ssh,
  statistics,
  security,
  general,
  bots;

  static const projectSections = [skills, mcp, lsp];

  SettingsSection get inProject =>
      projectSections.contains(this) ? this : skills;
}
