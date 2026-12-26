import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../shared/studio_markdown.dart';
import '../../../../shared/session_reference_widgets.dart';

/// Selection belongs only to the frozen body, not submission status or controls.
/// Markdown rendering stays shared with Timeline; no content permit or image
/// download is created for this temporary submission.
class ComposerSubmissionBody extends StatelessWidget {
  const ComposerSubmissionBody({
    required this.submission,
    required this.isSafeLink,
    required this.onLink,
    this.onOpenSessionReference,
    this.onSessionReference,
    this.referenceProjectNames = const {},
    super.key,
  });

  final ComposerSubmission submission;
  final Map<String, String> referenceProjectNames;
  final bool Function(String) isSafeLink;
  final ValueChanged<String> onLink;
  final ValueChanged<SessionReference>? onOpenSessionReference;
  final ValueChanged<SessionReference>? onSessionReference;

  @override
  Widget build(BuildContext context) => SelectionArea(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        SessionReferenceRail(
          references: submission.sessionReferences,
          projectNames: referenceProjectNames,
          onOpen: onOpenSessionReference,
          onReference: onSessionReference,
        ),
        if (submission.text.isNotEmpty)
          StudioMarkdown(
            id: 'composer-submission-${submission.inputId}',
            text: submission.text,
            isSafeLink: isSafeLink,
            onLink: onLink,
            imageBuilder: (_, url) => SelectionContainer.disabled(
              child: TextButton.icon(
                onPressed: isSafeLink(url) ? () => onLink(url) : null,
                icon: const Icon(Icons.open_in_new),
                label: Text(url),
              ),
            ),
          ),
      ],
    ),
  );
}
