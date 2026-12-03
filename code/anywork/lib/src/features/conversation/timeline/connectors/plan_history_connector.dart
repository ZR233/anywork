import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_markdown.dart';
import '../state/chat_item_presentation.dart';
import '../views/plan_detail_view.dart';
import '../views/plan_receipt_view.dart';
import 'plan_detail_connector.dart';
import 'timeline_feed_body_connector.dart';

/// The selected receipt's public fields and the feed that admitted them.
final class PlanHistoryRequest {
  const PlanHistoryRequest({
    required this.itemId,
    required this.decision,
    required this.document,
    required this.feedback,
    required this.reader,
  });

  final String itemId;
  final PlanReceiptDecision decision;
  final ChatBodyPresentation? document;
  final ChatBodyPresentation? feedback;
  final TimelineFeedBodyReader? reader;
}

class PlanHistoryScope extends InheritedWidget {
  const PlanHistoryScope({
    super.key,
    required this.openItemId,
    required this.onOpen,
    required super.child,
  });

  final String? openItemId;
  final ValueChanged<PlanHistoryRequest> onOpen;

  static PlanHistoryScope? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<PlanHistoryScope>();

  @override
  bool updateShouldNotify(PlanHistoryScope oldWidget) =>
      openItemId != oldWidget.openItemId || onOpen != oldWidget.onOpen;
}

/// The workspace mounts this connector only while the history tab is visible.
/// Its body reads belong to the original feed and can outlive the timeline row.
class PlanHistoryConnector extends StatelessWidget {
  const PlanHistoryConnector({
    super.key,
    required this.identity,
    required this.request,
  });

  final String identity;
  final PlanHistoryRequest request;

  @override
  Widget build(BuildContext context) {
    final reader = request.reader;
    Widget render(ChatBodyPresentation body, {required bool markdown}) {
      final id = '${request.itemId}:${body.key}';
      Widget text(String value) => markdown
          ? PlanDocumentMarkdown(
              identity: id,
              text: value,
              isCurrent: reader?.isActive,
            )
          : StudioPlainText(id: id, text: value);
      if (body.hasInline) return text(body.text!);
      return TimelineFeedBodyConnector(
        itemId: request.itemId,
        reference: body.feedReference!,
        label: context.l10n.interactionPlanDetailsTitle,
        disclosed: true,
        showInlineCopy: true,
        bodyBuilder: text,
        witness: (_, child) => child,
      );
    }

    final detail = PlanDetailView(
      identity: identity,
      body: switch (request.document) {
        final document? => render(document, markdown: true),
        null => null,
      },
      feedback: switch (request.feedback) {
        final feedback? => render(feedback, markdown: false),
        null => null,
      },
    );
    return reader == null
        ? detail
        : TimelineFeedContent(
            identity: reader.identity,
            generation: reader.generation,
            isActive: reader.isActive,
            readBodyWindow: reader.readBodyWindow,
            child: detail,
          );
  }
}
