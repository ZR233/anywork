import 'package:anywork_client/models.dart';
import 'package:test/test.dart';

SessionReference reference(int id) => SessionReference(
  threadId: 'root-$id',
  title: 'Source $id',
  workspaceId: 'project-$id',
);

void main() {
  test(
    'reference edits preserve identity order and reject overflow atomically',
    () {
      const initial = ComposerThreadState.idle(draft: 'keep text');
      final sixteen = List.generate(16, reference);
      final draft = initial.updateSessionReferences([
        sixteen.first,
        ...sixteen,
      ]);
      expect(draft.sessionReferences, sixteen);
      expect(draft.draft, 'keep text');
      expect(() => draft.sessionReferences.clear(), throwsUnsupportedError);
      expect(
        () => draft.updateSessionReferences([...sixteen, reference(16)]),
        throwsArgumentError,
      );
      expect(draft.sessionReferences, sixteen);
      expect(draft.updateDraft('edited').sessionReferences, sixteen);
      expect(draft.updateAttachments(const []).sessionReferences, sixteen);
    },
  );

  test(
    'reference-only input participates in draft lifecycle and value identity',
    () {
      final referenceOnly = const ComposerThreadState.idle()
          .updateSessionReferences([reference(1)]);
      final submitting = referenceOnly.beginSubmission();
      expect(submitting.isSubmissionPending, isTrue);
      final failed = submitting.fail(
        StateError('rejected'),
        submissionRevision: submitting.submissionRevision,
      );
      expect(failed.sessionReferences, [reference(1)]);
      expect(referenceOnly, isNot(const ComposerThreadState.idle()));
      expect(
        const StartSessionProjectDraft().copyWith(
          sessionReferences: [reference(1)],
        ),
        isNot(const StartSessionProjectDraft()),
      );
    },
  );

  test(
    'temporary and canonical messages retain immutable structured sources',
    () {
      final references = [reference(1)];
      final echo = ComposerSubmission(
        inputId: 'input',
        text: '@Source 2',
        attachments: const [],
        sessionReferences: references,
        phase: ComposerSubmissionPhase.sending,
      );
      final history = TimelineUserMessage(
        id: 'message',
        seq: 1,
        inputId: 'input',
        channel: 'user',
        text: '@Source 2',
        attachments: const [],
        sessionReferences: references,
      );
      references.clear();
      expect(echo.sessionReferences, [reference(1)]);
      expect(
        echo.withPhase(ComposerSubmissionPhase.accepted).sessionReferences,
        [reference(1)],
      );
      expect(history.sessionReferences, [reference(1)]);
      expect(() => history.sessionReferences.clear(), throwsUnsupportedError);
      final textOnly = TimelineUserMessage(
        id: 'plain',
        seq: 2,
        channel: 'user',
        text: '@Source 2 root-2',
        attachments: const [],
      );
      expect(
        textOnly.sessionReferences,
        isEmpty,
        reason: 'Display text must never reconstruct authorization',
      );
    },
  );
}
