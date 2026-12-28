/// Pure Dart account-feature selectors for Driver and Widget Previewer.
///
/// Values include account kind so Native and ACP IDs cannot share a target.
/// No Flutter, generated presentation, SDK or application owner dependency.
library;

import 'dart:convert';

abstract final class AccountViewKeyValues {
  static String template(String kind, String id) =>
      'accounts-template:${jsonEncode([kind, id])}';
  static String row(String kind, String id) =>
      'accounts-row:${jsonEncode([kind, id])}';
  static String rowMenu(String kind, String id) =>
      'accounts-row-menu:${jsonEncode([kind, id])}';
  static String modelEnabled(String kind, String accountId, String modelId) =>
      'accounts-model-enabled:${jsonEncode([kind, accountId, modelId])}';
  static String modelDetails(String kind, String accountId, String modelId) =>
      'accounts-model-details:${jsonEncode([kind, accountId, modelId])}';
  static String modelReadout(String kind, String accountId, String modelId) =>
      'accounts-model-readout:${jsonEncode([kind, accountId, modelId])}';
  static String modelItem(String kind, String accountId, String modelId) =>
      'accounts-model-item:${jsonEncode([kind, accountId, modelId])}';
  static String detailsScroll(String kind, String id) =>
      'accounts-details-scroll:${jsonEncode([kind, id])}';
  static String editorScroll(String kind, String editorId) =>
      'accounts-editor-scroll:${jsonEncode([kind, editorId])}';
  static String manualItem(String editorKey) =>
      'accounts-manual-item:${jsonEncode(editorKey)}';
  static String editorField(String editorId, String field) =>
      'accounts-editor-field:${jsonEncode([editorId, field])}';
  static String manualField(String editorKey, String field) =>
      'accounts-manual-field:${jsonEncode([editorKey, field])}';
  static String acpAction(String action) => 'accounts-acp-action:$action';

  static String rowUpgrade(String kind, String id) =>
      'account-row-upgrade:$kind/$id';

  static String rowCancelUpgrade(String kind, String id) =>
      'account-row-cancel-upgrade:$kind/$id';

  static String rowCheckUpdate(String kind, String id) =>
      'account-row-check-update:$kind/$id';

  static String categoryChip(String category) => 'accounts-category:$category';

  static const refreshAll = 'accounts-refresh-all';

  static const disabledGroupToggle = 'accounts-disabled-group-toggle';

  static const inspector = 'accounts-inspector';

  static const inspectorPrev = 'accounts-inspector-prev';

  static const inspectorNext = 'accounts-inspector-next';

  static const inspectorClose = 'accounts-inspector-close';

  static const inspectorReopen = 'accounts-inspector-reopen';

  static const inspectorEdit = 'accounts-inspector-edit';

  static const inspectorRefresh = 'accounts-inspector-refresh';

  static const inspectorOpenDetails = 'accounts-inspector-open-details';

  static String inspectorUpgrade(String kind, String id) =>
      'account-inspector-upgrade:$kind/$id';

  static String inspectorCancelUpgrade(String kind, String id) =>
      'account-inspector-cancel-upgrade:$kind/$id';

  static String inspectorCheckUpdate(String kind, String id) =>
      'account-inspector-check-update:$kind/$id';
}
