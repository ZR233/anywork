import 'dart:convert';

import 'package:anywork_client/acp_sessions.dart';
import 'package:crypto/crypto.dart';

// The composer and draft are sampled before clicking. Client publications
// supply the send transition and the independently observed display entries.
final class AgySubmissionEvidence {
  AgySubmissionEvidence({
    required this._expectedPrompt,
    required this._composerTextBeforeClick,
    required this._draftTextBeforeClick,
    required AcpConversationState before,
  }) : contentStartIndex = before.content.length,
       _content = before.content {
    if (before.sendPending || before.activeRun != null) {
      throw StateError('Submission observer must be armed before an idle send');
    }
  }

  final String _expectedPrompt;
  final String _composerTextBeforeClick;
  final String _draftTextBeforeClick;
  final int contentStartIndex;
  List<AcpConversationContentItem> _content;
  bool _wasPending = false;
  int _sendPendingRises = 0;

  int get sendPendingRises => _sendPendingRises;

  void observe(AcpConversationState state) {
    final risingEdge = state.sendPending && !_wasPending;
    _wasPending = state.sendPending;
    _content = state.content;
    if (!risingEdge) return;
    _sendPendingRises++;
    if (_sendPendingRises > 1) {
      throw StateError('More than one Client sendPending rise in one phase');
    }
  }

  void verifyInput() {
    if (_composerTextBeforeClick != _expectedPrompt) {
      throw StateError('Composer text before click differs; body omitted');
    }
    if (_draftTextBeforeClick != _expectedPrompt) {
      throw StateError('Draft text before click differs; body omitted');
    }
  }

  void verify() {
    if (_sendPendingRises != 1) {
      throw StateError('Expected exactly one Client sendPending rise');
    }
    verifyInput();
  }

  Map<String, Object?> diagnostics() => {
    'contentStartIndex': contentStartIndex,
    'composerTextBeforeClick': _compareText(
      _composerTextBeforeClick,
      _expectedPrompt,
    ),
    'draftTextBeforeClick': _compareText(
      _draftTextBeforeClick,
      _expectedPrompt,
    ),
    'sendPendingRises': _sendPendingRises,
    'displayedUserEntries': [
      for (final (offset, item) in _content.skip(contentStartIndex).indexed)
        if (item case AcpConversationMessageItem(
          kind: AcpConversationMessageKind.user,
        ))
          {
            'index': contentStartIndex + offset,
            ..._message(item, _expectedPrompt),
          },
    ],
  };
}

String _text(AcpConversationMessageItem item) => item.chunks
    .map((chunk) => chunk.content)
    .whereType<AcpTextContentView>()
    .map((block) => block.text)
    .join();

Map<String, Object?> _message(
  AcpConversationMessageItem item,
  String expected,
) => {
  ..._compareText(_text(item), expected),
  'chunks': [
    for (final chunk in item.chunks)
      {
        'type': chunk.content.runtimeType.toString(),
        'payload': _summary(switch (chunk.content) {
          AcpTextContentView(:final text) => text,
          AcpImageContentView(:final data) => data,
          AcpAudioContentView(:final data) => data,
          AcpResourceLinkView(:final uri) => uri,
          AcpEmbeddedResourceView(:final resource) => switch (resource) {
            AcpTextResourceContentsView(:final text) => text,
            AcpBlobResourceContentsView(:final blob) => blob,
          },
        }),
      },
  ],
};

Map<String, Object?> _compareText(String text, String expected) {
  var difference = 0;
  while (difference < text.length &&
      difference < expected.length &&
      text.codeUnitAt(difference) == expected.codeUnitAt(difference)) {
    difference++;
  }
  return {
    'text': _summary(text),
    'equalsExpectedText': text == expected,
    'firstDifferenceUtf16': text == expected ? null : difference,
  };
}

Map<String, Object?> _summary(String text) => {
  'utf16Length': text.length,
  'utf8Bytes': utf8.encode(text).length,
  'sha256': sha256.convert(utf8.encode(text)).toString(),
};
