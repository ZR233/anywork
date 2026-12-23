import 'package:anywork/src/features/settings/bots/bots.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import 'bots_preview_fixtures.dart';
import 'bots_preview_host.dart';

@Preview(
  name: 'Overview / Empty Onboarding / 980 wide',
  group: 'Bots · Overview',
  size: Size(980, 760),
)
Widget botsOverviewEmptyPreview() => botsPreviewHost(
  (record) => BotsOverviewPreviewScenario(
    snapshot: BotsPreviewFixtures.emptySnapshot,
    record: record,
  ),
  scenarioIdentity: 'bots-overview-empty',
);

@Preview(
  name: 'Overview / Multi-Bot List / 980 wide',
  group: 'Bots · Overview',
  size: Size(980, 860),
)
Widget botsOverviewListPreview() => botsPreviewHost(
  (record) => BotsOverviewPreviewScenario(
    snapshot: BotsPreviewFixtures.overviewSnapshot,
    record: record,
  ),
  scenarioIdentity: 'bots-overview-list',
);

@Preview(
  name: 'Overview / Multi-Bot List / 420 narrow',
  group: 'Bots · Overview',
  size: Size(420, 860),
)
Widget botsOverviewListNarrowPreview() => botsPreviewHost(
  (record) => BotsOverviewPreviewScenario(
    snapshot: BotsPreviewFixtures.overviewSnapshot,
    record: record,
  ),
  scenarioIdentity: 'bots-overview-list-narrow',
);

@Preview(
  name: 'Overview / QR Registration Waiting / 980 wide',
  group: 'Bots · Overview',
  size: Size(980, 860),
)
Widget botsOverviewQrWaitingPreview() => botsPreviewHost(
  (record) => BotsOverviewPreviewScenario(
    snapshot: BotsPreviewFixtures.registrationWaitingSnapshot,
    record: record,
  ),
  scenarioIdentity: 'bots-overview-qr-waiting',
);

@Preview(
  name: 'Setup / Scan Mode / 920 wide',
  group: 'Bots · Setup',
  size: Size(920, 760),
)
Widget botsSetupScanPreview() => botsPreviewHost(
  (record) => BotSetupPreviewScenario(
    initialManual: false,
    modelConfigured: true,
    record: record,
  ),
  scenarioIdentity: 'bots-setup-scan',
);

@Preview(
  name: 'Setup / Manual Official 3-Step / 920 wide',
  group: 'Bots · Setup',
  size: Size(920, 1280),
)
Widget botsSetupManualPreview() => botsPreviewHost(
  (record) => BotSetupPreviewScenario(
    initialManual: true,
    modelConfigured: false,
    record: record,
  ),
  scenarioIdentity: 'bots-setup-manual',
);

@Preview(
  name: 'Details / Healthy + Pairing + Conversations / 920 wide',
  group: 'Bots · Details',
  size: Size(920, 1280),
)
Widget botsDetailsHealthyPreview() => botsPreviewHost(
  (record) => BotDetailsPreviewScenario(
    bot: BotsPreviewFixtures.healthyBot,
    conversationPage: BotsPreviewFixtures.conversationPage,
    record: record,
  ),
  scenarioIdentity: 'bots-details-healthy',
);

@Preview(
  name: 'Delete Config / Interactive / 920 wide',
  group: 'Bots · Details',
  size: Size(920, 1000),
)
Widget botsDeleteConfigPreview() => botsPreviewHost(
  (record) => BotDeletePreviewScenario(record: record),
  scenarioIdentity: 'bots-delete-config',
);

@Preview(
  name: 'Delete Config / Last Bot / 420 narrow',
  group: 'Bots · Details',
  size: Size(420, 860),
)
Widget botsDeleteLastConfigPreview() => botsPreviewHost(
  (record) => BotDeletePreviewScenario(record: record, lastBot: true),
  scenarioIdentity: 'bots-delete-last-config',
);

@Preview(
  name: 'Details / 21001 Policy Error + Checklist / 920 wide',
  group: 'Bots · Details',
  size: Size(920, 1180),
)
Widget botsDetailsErrorChecklistPreview() => botsPreviewHost(
  (record) => BotDetailsPreviewScenario(
    bot: BotsPreviewFixtures.policyErrorBot,
    conversationPage: BotsPreviewFixtures.emptyConversationPage,
    record: record,
  ),
  scenarioIdentity: 'bots-details-error-checklist',
);

@Preview(
  name: 'Editor / Edit Bot & Credentials Dialog / 640',
  group: 'Bots · Details',
  size: Size(640, 760),
)
Widget botsEditorDialogPreview() => botsPreviewHost(
  (record) => Center(
    child: BotEditorDialog(
      bot: BotsPreviewFixtures.healthyBot,
      projects: BotsPreviewFixtures.projects,
      onSave: (edits) async => record('saved ${edits.name}'),
    ),
  ),
  scenarioIdentity: 'bots-editor-dialog',
);

@Preview(
  name: 'Platform Tools / History + Partial Send Receipt / 920 wide',
  group: 'Bots · Platform Tools',
  size: Size(920, 1120),
)
Widget botsPlatformToolsPreview() => botsPreviewHost(
  (record) => BotPlatformToolsPreviewScenario(record: record),
  scenarioIdentity: 'bots-platform-tools',
);

@Preview(
  name: 'Overview / Short window / 1.5x text',
  group: 'Bots · Overview',
  size: Size(420, 520),
)
Widget botsOverviewShortPreview() => botsPreviewHost(
  (record) => BotsOverviewPreviewScenario(
    snapshot: BotsPreviewFixtures.overviewSnapshot,
    record: record,
  ),
  scenarioIdentity: 'bots-overview-short',
  textScale: 1.5,
);

@Preview(
  name: 'Manual setup / Short window / 1.5x text',
  group: 'Bots · Setup',
  size: Size(380, 520),
)
Widget botsSetupManualShortPreview() => botsPreviewHost(
  (record) => BotSetupPreviewScenario(
    initialManual: true,
    modelConfigured: true,
    record: record,
  ),
  scenarioIdentity: 'bots-setup-manual-short',
  locale: const Locale('en'),
  textScale: 1.5,
);

@Preview(
  name: 'Details / Short window / 1.5x text',
  group: 'Bots · Details',
  size: Size(420, 520),
)
Widget botsDetailsShortPreview() => botsPreviewHost(
  (record) => BotDetailsPreviewScenario(
    bot: BotsPreviewFixtures.healthyBot,
    conversationPage: BotsPreviewFixtures.conversationPage,
    record: record,
  ),
  scenarioIdentity: 'bots-details-short',
  textScale: 1.5,
);

@Preview(
  name: 'Platform receipt / Short window / 1.5x text',
  group: 'Bots · Platform Tools',
  size: Size(420, 520),
)
Widget botsPlatformToolsShortPreview() => botsPreviewHost(
  (record) => BotPlatformToolsPreviewScenario(record: record),
  scenarioIdentity: 'bots-platform-tools-short',
  locale: const Locale('en'),
  textScale: 1.5,
);
