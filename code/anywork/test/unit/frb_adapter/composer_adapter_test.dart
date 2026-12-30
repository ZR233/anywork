import 'dart:typed_data';

import 'package:anywork/src/infrastructure/frb/studio_api.dart';
import 'package:anywork/src/rust/api/studio/handlers/acp_business.dart'
    show BridgeAcpPreparedComposer;
import 'package:anywork/src/rust/api/studio/types/acp_business.dart' as acp;
import 'package:anywork/src/rust/api/studio/types/attachment.dart' as wire;
import 'package:anywork/src/rust/api/studio/types/response.dart' as response;
import 'package:anywork/src/rust/frb_generated.dart' show RustLibApi;
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../../support/frb_test_lifecycle.dart';

final class _Api implements RustLibApi {
  _Api({this.domain = wire.BridgeAttachmentDomain.workspace});
  final wire.BridgeAttachmentDomain domain;
  wire.BridgeStudioPromptInput? input;
  List<wire.BridgeComposerAttachmentSource>? acpSources;
  List<wire.BridgeSessionReference>? acpReferences;
  final acpExpectedRuns = <acp.BridgeAcpRunId?>[];
  String? operationId;
  String? cancelled;
  String? cancelledAcp;

  @override
  Future<response.SubmitPromptResponse>
  crateApiStudioHandlersPromptSubmitPrompt({
    required String threadId,
    required wire.BridgeStudioPromptInput input,
    required BigInt expectedModelRouteRevision,
  }) async {
    this.input = input;
    expect(expectedModelRouteRevision, BigInt.from(7));
    return response.SubmitPromptResponse(
      threadId: threadId,
      inputId: input.inputId,
      revision: BigInt.one,
    );
  }

  @override
  Future<BridgeAcpPreparedComposer>
  crateApiStudioHandlersAcpBusinessPrepareAcpComposer({
    required acp.BridgeAcpSessionTarget target,
    required String operationId,
  }) async {
    this.operationId = operationId;
    return _PreparedComposer(this, target, operationId);
  }

  acp.BridgeAcpComposerReceipt acpReceipt(
    acp.BridgeAcpSessionTarget target,
    String operationId,
  ) => acp.BridgeAcpComposerReceipt(
    operationId: operationId,
    targetInstance: target.instance,
    run: acp.BridgeAcpRunId(instance: BigInt.from(8), sequence: BigInt.one),
    submittedPresentation: [
      acp.BridgeAcpSubmittedAttachment(
        slot: 0,
        filename: 'file.png',
        mediaType: 'image/png',
        delivery: acp.BridgeAcpAttachmentDelivery.locationText,
        fallbackReason: acp.BridgeAcpAttachmentFallbackReason.budget,
        previewAttachmentId: 'preview',
        domain: domain,
        location: '/${domain.name}/file.png',
      ),
    ],
  );

  @override
  Future<bool> crateApiStudioHandlersAttachmentCancelComposerOperation({
    required String operationId,
  }) async {
    cancelled = operationId;
    return true;
  }

  @override
  Future<wire.BridgeThreadAttachmentLocation?>
  crateApiStudioHandlersAttachmentThreadAttachmentLocation({
    required String threadId,
    required String attachmentId,
  }) async {
    expect(threadId, 'thread');
    if (attachmentId == 'snapshot') return null;
    if (attachmentId == 'unknown') throw StateError('Unknown attachment');
    final workspace = attachmentId.startsWith('workspace');
    return wire.BridgeThreadAttachmentLocation(
      domain: workspace
          ? wire.BridgeAttachmentDomain.workspace
          : wire.BridgeAttachmentDomain.host,
      displayPath: workspace ? '/workspace/file.txt' : '/original/file.txt',
      localPath: attachmentId.endsWith('missing') ? null : '/original/file.txt',
    );
  }

  @override
  Future<List<wire.BridgeAttachmentRecord>>
  crateApiStudioHandlersAttachmentListThreadAttachmentRecords({
    required String threadId,
  }) async => [
    const wire.BridgeAttachmentRecord(
      id: 'image',
      modality: wire.BridgeAttachmentModality.image,
      mediaType: 'image/bmp',
      filename: 'file.bmp',
      storage: wire.BridgeAttachmentStorage.location(
        domain: wire.BridgeAttachmentDomain.workspace,
        hasPreview: true,
      ),
    ),
  ];

  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw StateError('Unexpected bridge call ${invocation.memberName}');
}

final class _PreparedComposer implements BridgeAcpPreparedComposer {
  _PreparedComposer(this.api, this.target, this.operationId);

  final _Api api;
  final acp.BridgeAcpSessionTarget target;
  final String operationId;
  bool _disposed = false;

  @override
  Future<acp.BridgeAcpComposerReceipt> submitWithExpectedRun({
    required String text,
    required List<wire.BridgeComposerAttachmentSource> attachments,
    required List<wire.BridgeSessionReference> sessionReferences,
    acp.BridgeAcpRunId? expectedActiveRun,
  }) async {
    expect(_disposed, isFalse);
    expect(text, 'question');
    api.acpSources = attachments;
    api.acpReferences = sessionReferences;
    api.acpExpectedRuns.add(expectedActiveRun);
    return api.acpReceipt(target, operationId);
  }

  @override
  Future<bool> cancel() async {
    expect(_disposed, isFalse);
    api.cancelledAcp = operationId;
    return true;
  }

  @override
  void dispose() {
    expect(_disposed, isFalse);
    _disposed = true;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw StateError('Unexpected opaque call ${invocation.memberName}');
}

void main() {
  test('ACP FRB retains the host domain and host presentation path', () async {
    final api = _Api(domain: wire.BridgeAttachmentDomain.host);
    TestFrbStudioTransport(mockApi: api);
    final prepared = await FrbAcpBusinessPort(ensureReady: () async {})
        .prepareComposer(
          AcpComposerRequest(
            target: AcpSessionTargetView(
              sessionId: 's',
              agentId: 'a',
              threadId: 'thread',
              instance: BigInt.one,
            ),
            operationId: 'host-op',
            text: 'question',
            attachments: const [],
          ),
        );
    final receipt = await prepared.submit();
    expect(api.acpExpectedRuns, [null]);
    expect(receipt.submittedPresentation.single.domain, AttachmentDomain.host);
    expect(receipt.submittedPresentation.single.location, '/host/file.png');
  });

  test('FRB submits ordered typed sources once, preserves bookmark and maps Location and cancellation', () async {
    final api = _Api();
    final transport = TestFrbStudioTransport(mockApi: api);
    final refs = [
      AttachmentRef(
        id: 'local',
        filename: 'file.png',
        modality: AttachmentModalityView.image,
        mediaType: 'image/png',
        source: AttachmentSource.localFile(
          '/original/file.png',
          securityBookmark: Uint8List.fromList([9]),
        ),
      ),
      AttachmentRef(
        id: 'clipboard',
        filename: 'clipboard.png',
        modality: AttachmentModalityView.image,
        mediaType: 'image/png',
        source: AttachmentSource.bytes(
          'clipboard.png',
          Uint8List.fromList([1, 2]),
        ),
      ),
      const AttachmentRef(
        id: 'url',
        filename: 'remote.pdf',
        modality: AttachmentModalityView.file,
        mediaType: 'application/pdf',
        source: AttachmentSource.remoteUrl('https://example.test/file.pdf'),
      ),
    ];
    await transport.submitPrompt(
      'thread',
      StudioPromptInput(
        inputId: 'operation',
        text: 'question',
        attachments: refs,
      ),
      expectedModelRouteRevision: 7,
    );
    final sources = api.input!.attachments;
    expect(api.input!.inputId, 'operation');
    expect(
      (sources[0] as wire.BridgeComposerAttachmentSource_LocalFile).path,
      '/original/file.png',
    );
    expect(
      (sources[0] as wire.BridgeComposerAttachmentSource_LocalFile)
          .securityBookmark,
      [9],
    );
    expect((sources[1] as wire.BridgeComposerAttachmentSource_Bytes).bytes, [
      1,
      2,
    ]);
    expect(
      (sources[2] as wire.BridgeComposerAttachmentSource_RemoteUrl).url,
      'https://example.test/file.pdf',
    );
    final port = FrbAcpBusinessPort(ensureReady: () async {});
    final prepared = await port.prepareComposer(
      AcpComposerRequest(
        target: AcpSessionTargetView(
          sessionId: 's',
          agentId: 'a',
          threadId: 'thread',
          instance: BigInt.from(91),
        ),
        operationId: 'acp-operation',
        sessionReferences: const [
          SessionReference(
            threadId: 'source',
            title: 'Example',
            workspaceId: 'other',
          ),
        ],
        expectedActiveRun: AcpRunIdView(
          instance: BigInt.from(8),
          sequence: BigInt.from(12),
        ),
        text: 'question',
        attachments: refs,
      ),
    );
    final receipt = await prepared.submit();
    expect(api.operationId, 'acp-operation');
    expect(api.acpSources, sources);
    expect(api.acpReferences!.single.threadId, 'source');
    expect(api.acpReferences!.single.workspaceId, 'other');
    expect(api.acpExpectedRuns, [
      acp.BridgeAcpRunId(instance: BigInt.from(8), sequence: BigInt.from(12)),
    ]);
    expect(receipt.targetInstance, BigInt.from(91));
    expect(receipt.run.instance, BigInt.from(8));
    expect(receipt.submittedPresentation.single.previewAttachmentId, 'preview');
    expect(
      receipt.submittedPresentation.single.domain,
      AttachmentDomain.workspace,
    );
    expect(
      receipt.submittedPresentation.single.location,
      '/workspace/file.png',
    );
    expect(
      receipt.submittedPresentation.single.fallbackReason,
      AcpAttachmentFallbackReason.budget,
    );
    final records = await transport.listThreadAttachmentRecords('thread');
    final storage = records.single.storage as LocationAttachmentStorage;
    expect(storage.domain, AttachmentDomain.workspace);
    expect(storage.hasPreview, isTrue);
    expect(await transport.cancelComposerOperation('cancel-operation'), isTrue);
    expect(api.cancelled, 'cancel-operation');
    expect(await prepared.cancel(), isFalse);
    final cancelled = await port.prepareComposer(
      AcpComposerRequest(
        target: AcpSessionTargetView(
          sessionId: 's',
          agentId: 'a',
          threadId: 'thread',
          instance: BigInt.from(91),
        ),
        operationId: 'acp-cancel',
        text: 'question',
        attachments: const [],
      ),
    );
    expect(await cancelled.cancel(), isTrue);
    expect(api.cancelledAcp, 'acp-cancel');
    for (final (id, domain, displayPath, localPath) in [
      (
        'file',
        AttachmentDomain.host,
        '/original/file.txt',
        '/original/file.txt',
      ),
      ('missing', AttachmentDomain.host, '/original/file.txt', null),
      (
        'workspace',
        AttachmentDomain.workspace,
        '/workspace/file.txt',
        '/original/file.txt',
      ),
      (
        'workspace-missing',
        AttachmentDomain.workspace,
        '/workspace/file.txt',
        null,
      ),
    ]) {
      final location = await transport.threadAttachmentLocation('thread', id);
      expect(
        (location?.domain, location?.displayPath, location?.localPath),
        (domain, displayPath, localPath),
        reason: id,
      );
    }
    expect(
      await transport.threadAttachmentLocation('thread', 'snapshot'),
      isNull,
    );
    await expectLater(
      transport.threadAttachmentLocation('thread', 'unknown'),
      throwsA(isA<StudioFailure>()),
    );
  });
}
