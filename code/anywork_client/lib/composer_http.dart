/// Streaming HTTP Composer boundary. No Flutter or FRB dependency.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'acp_sessions.dart';
import 'models.dart';
import 'src/http/remote_attachment_reader.dart';

final class ComposerHttpException implements Exception {
  const ComposerHttpException(this.statusCode, this.body);
  final int statusCode;
  final String body;
  @override
  String toString() => 'Composer HTTP $statusCode: $body';
}

final class ComposerHttpCleanupFailure implements Exception {
  const ComposerHttpCleanupFailure(this.cause, this.cleanupError);
  final Object cause;
  final Object cleanupError;
}

enum ComposerCancellationResult {
  notFound,
  cancelled,
  submitted,
  rejected,
  unknown,
}

final class ComposerHttpClient {
  ComposerHttpClient({
    required this.baseUri,
    required this.client,
    this.headers = const {},
    this.operationTimeout = const Duration(minutes: 5),
    this.requestTimeout = const Duration(seconds: 30),
    this.cancellationTimeout = const Duration(seconds: 10),
    RemoteAttachmentReader? remoteReader,
  }) : _remoteReader = remoteReader ?? RemoteAttachmentReader();

  static const maxControlBytes = 4 * 1024 * 1024;
  final Uri baseUri;
  final HttpClient client;
  final Map<String, String> headers;
  final Duration operationTimeout;
  final Duration requestTimeout;
  final Duration cancellationTimeout;
  final RemoteAttachmentReader _remoteReader;
  final _operations = <String, _UploadOperation>{};

  Uri _uri(List<String> segments, [Map<String, String>? query]) =>
      baseUri.replace(
        pathSegments: [
          ...baseUri.pathSegments.where((part) => part.isNotEmpty),
          'api',
          'v1',
          ...segments,
        ],
        queryParameters: query,
      );

  void _check(_UploadOperation? operation) {
    if (operation?.expired == true)
      throw TimeoutException('Composer operation timed out');
    if (operation?.cancelled == true)
      throw StateError('Composer operation cancelled');
  }

  Duration _budget(_UploadOperation? operation, [Duration? limit]) {
    final ceiling = limit ?? requestTimeout;
    if (operation == null) return ceiling;
    final remaining = operationTimeout - operation.clock.elapsed;
    if (remaining <= Duration.zero)
      throw TimeoutException('Composer operation timed out');
    return remaining < ceiling ? remaining : ceiling;
  }

  Future<HttpClientRequest> _request(
    String method,
    Uri uri, {
    _UploadOperation? operation,
  }) async {
    _check(operation);
    var abandoned = false;
    final opening = client.openUrl(method, uri);
    unawaited(
      opening.then<void>((request) {
        if (abandoned ||
            operation?.cancelled == true ||
            operation?.expired == true)
          request.abort();
      }, onError: (Object _, StackTrace _) {}),
    );
    final request = await opening.timeout(
      _budget(operation),
      onTimeout: () {
        abandoned = true;
        throw TimeoutException('Composer request opening timed out');
      },
    );
    if (operation?.cancelled == true || operation?.expired == true) {
      request.abort();
      _check(operation);
    }
    headers.forEach(request.headers.set);
    return request;
  }

  Future<String> _readControl(
    HttpClientResponse response, [
    _UploadOperation? operation,
  ]) async {
    return await (() async {
      final bytes = BytesBuilder(copy: false);
      await for (final chunk in response.timeout(requestTimeout)) {
        if (bytes.length + chunk.length > maxControlBytes) {
          throw const FormatException(
            'Composer control response exceeds 4 MiB',
          );
        }
        bytes.add(chunk);
      }
      return utf8.decode(bytes.takeBytes());
    })().timeout(_budget(operation));
  }

  Future<Object?> _json(
    String method,
    Uri uri,
    Object? body, {
    Set<int> statuses = const {200},
    _UploadOperation? operation,
  }) async {
    final encoded = utf8.encode(jsonEncode(body));
    if (encoded.length > maxControlBytes) {
      throw const FormatException('Composer control request exceeds 4 MiB');
    }
    final request = await _request(method, uri, operation: operation);
    _check(operation);
    // POST cannot be revoked by dropping its response. Keep observing the result.
    if (operation != null) operation.commitStarted = true;
    request.headers.contentType = ContentType.json;
    request.contentLength = encoded.length;
    request.add(encoded);
    try {
      final response = await request.close().timeout(_budget(operation));
      final text = await _readControl(response, operation);
      if (!statuses.contains(response.statusCode))
        throw ComposerHttpException(response.statusCode, text);
      return text.isEmpty ? null : jsonDecode(text);
    } catch (_) {
      request.abort();
      rethrow;
    }
  }

  Stream<List<int>> _file(String path, _UploadOperation operation) async* {
    final file = File(path);
    final before = await file.stat();
    if (before.type != FileSystemEntityType.file)
      throw FileSystemException('Attachment is not a file', path);
    final handle = await file.open();
    try {
      if (await handle.length() != before.size)
        throw FileSystemException('Attachment changed before upload', path);
      var read = 0;
      while (true) {
        _check(operation);
        final chunk = await handle.read(64 * 1024);
        if (chunk.isEmpty) break;
        read += chunk.length;
        yield chunk;
      }
      final after = await file.stat();
      if (read != before.size ||
          await handle.length() != before.size ||
          after.size != before.size ||
          after.modified != before.modified ||
          after.type != before.type) {
        throw FileSystemException('Attachment changed during upload', path);
      }
    } finally {
      await handle.close();
    }
  }

  Future<List<Map<String, Object?>>> _upload(
    String id,
    List<AttachmentRef> refs,
    _UploadOperation operation,
  ) async {
    final uploaded = <Map<String, Object?>>[];
    for (var slot = 0; slot < refs.length; slot++) {
      _check(operation);
      final ref = refs[slot];
      final request = await _request(
        'PUT',
        _uri(
          ['composer', 'operations', id, 'attachments', '$slot'],
          {'filename': ref.filename},
        ),
        operation: operation,
      );
      _check(operation);
      operation.uploads.add(request);
      operation.startedUploads++;
      try {
        request.headers.contentType = ContentType.binary;
        switch (ref.source) {
          case LocalFileAttachmentSource(:final path):
            await request
                .addStream(_file(path, operation))
                .timeout(_budget(operation, operationTimeout));
          case BytesAttachmentSource(:final bytes):
            request.contentLength = bytes.length;
            request.add(bytes);
          case SavedDraftAttachmentSource(:final read):
            final bytes = await read().timeout(_budget(operation));
            _check(operation);
            request.contentLength = bytes.length;
            request.add(bytes);
          case RemoteUrlAttachmentSource(:final url):
            await request
                .addStream(
                  _remoteReader.read(
                    url,
                    cancelled: operation.cancelSignal.future,
                  ),
                )
                .timeout(_budget(operation, operationTimeout));
        }
        _check(operation);
        final response = await request.close().timeout(_budget(operation));
        // Once headers arrived, finish observing the bounded token response even
        // on cancellation. Every late token belongs to this cleanup owner.
        operation.uploads.remove(request);
        final text = await _readControl(response, operation);
        if (response.statusCode != 200)
          throw ComposerHttpException(response.statusCode, text);
        final token =
            (jsonDecode(text) as Map<String, dynamic>)['sourceRef'] as String;
        operation.tokens.add(token);
        operation.receivedTokens++;
        uploaded.add({'kind': 'sourceRef', 'sourceRef': token});
        _check(operation);
      } catch (_) {
        request.abort();
        rethrow;
      } finally {
        operation.uploads.remove(request);
      }
    }
    return uploaded;
  }

  Future<T> _submit<T>(
    String id,
    List<AttachmentRef> attachments,
    Future<T> Function(List<Map<String, Object?>>, _UploadOperation) commit,
  ) async {
    if (_operations.containsKey(id))
      throw StateError('Composer operation already in flight');
    final operation = _UploadOperation();
    _operations[id] = operation;
    final timer = Timer(operationTimeout, () {
      operation.expired = true;
      operation.abortUploads();
    });
    try {
      final frozen = List<AttachmentRef>.unmodifiable(
        attachments.map((ref) => ref.freeze()),
      );
      final refs = await _upload(id, frozen, operation);
      _check(operation);
      final result = await commit(refs, operation);
      operation.submitted = true;
      operation.tokens.clear();
      return result;
    } catch (error) {
      operation.rejected =
          error is ComposerHttpException &&
          error.statusCode >= 400 &&
          error.statusCode < 500;
      try {
        await _cleanup(id, operation);
      } catch (cleanupError) {
        throw ComposerHttpCleanupFailure(error, cleanupError);
      }
      if (operation.cancelled && !operation.commitStarted)
        throw StateError('Composer operation cancelled');
      rethrow;
    } finally {
      timer.cancel();
      operation.abortUploads();
      operation.done.complete();
      if (operation.tokens.isEmpty) _operations.remove(id);
    }
  }

  Future<Object?> submitPrompt(
    String threadId,
    StudioPromptInput input, {
    required int expectedModelRouteRevision,
  }) => _submit(
    input.inputId,
    input.attachments,
    (refs, operation) => _json('POST', _uri(['threads', threadId, 'prompts']), {
      'input': {
        'inputId': input.inputId,
        'text': input.text,
        'attachments': refs,
      },
      'expectedModelRouteRevision': expectedModelRouteRevision,
    }, operation: operation),
  );

  Future<Object?> startThread(
    String workspaceId,
    StudioPromptInput input, {
    required Map<String, Object?> options,
  }) => _submit(
    input.inputId,
    input.attachments,
    (refs, operation) =>
        _json('POST', _uri(['projects', workspaceId, 'threads']), {
          ...options,
          'input': {
            'inputId': input.inputId,
            'text': input.text,
            'attachments': refs,
          },
        }, operation: operation),
  );

  Future<AcpComposerReceipt> submitComposer(AcpComposerRequest request) =>
      _submit(request.operationId, request.attachments, (
        refs,
        operation,
      ) async {
        final target = request.target;
        final json = await _json(
          'POST',
          _uri(['acp', 'sessions', 'submit-composer']),
          {
            'target': {
              'sessionId': target.sessionId,
              'agentId': target.agentId,
              'threadId': target.threadId,
              'instance': target.instance.toInt(),
            },
            'operationId': request.operationId,
            'text': request.text,
            'attachments': refs,
            if (request.expectedActiveRun case final run?)
              'expectedActiveRun': {
                'instance': run.instance.toInt(),
                'sequence': run.sequence.toInt(),
              },
          },
          operation: operation,
        ) as Map<String, dynamic>;
        final run = json['run'] as Map<String, dynamic>;
        return AcpComposerReceipt(
          operationId: json['operationId'] as String,
          targetInstance: BigInt.from(json['targetInstance'] as num),
          run: AcpRunIdView(
            instance: BigInt.from(run['instance'] as num),
            sequence: BigInt.from(run['sequence'] as num),
          ),
          submittedPresentation: [
            for (final value in json['submittedPresentation'] as List)
              AcpSubmittedAttachment(
                slot: value['slot'] as int,
                filename: value['filename'] as String,
                mediaType: value['mediaType'] as String,
                delivery: AcpAttachmentDelivery.values.byName(
                  value['delivery'] as String,
                ),
                fallbackReason: value['fallbackReason'] == null
                    ? null
                    : AcpAttachmentFallbackReason.values.byName(
                        value['fallbackReason'] as String,
                      ),
                previewAttachmentId: value['previewAttachmentId'] as String?,
                domain: value['domain'] == null
                    ? null
                    : AttachmentDomain.values.byName(value['domain'] as String),
                location: value['location'] as String?,
              ),
          ],
        );
      });

  Future<void> _cleanup(String id, _UploadOperation operation) {
    final next = operation.cleanup.then((_) async {
      // Never clear a whole generation on a 404 from one obsolete token.
      while (operation.tokens.isNotEmpty) {
        final token = operation.tokens.last;
        await _json(
          'DELETE',
          _uri(['composer', 'operations', id, 'attachments']),
          {'sourceRef': token},
          statuses: const {204, 404},
        );
        operation.tokens.remove(token);
      }
    });
    operation.cleanup = next.then<void>(
      (_) {},
      onError: (Object _, StackTrace _) {},
    );
    return next;
  }

  Future<ComposerCancellationResult> cancelComposerOperation(String id) async {
    final operation = _operations[id];
    if (operation == null) return ComposerCancellationResult.notFound;
    operation.cancelled = true;
    operation.abortUploads();
    try {
      // No DELETE races an unfinished PUT: an old token remains valid for the
      // complete operation, and a delayed open can no longer dispatch a body.
      await operation.done.future.timeout(cancellationTimeout);
      await _cleanup(id, operation).timeout(cancellationTimeout);
    } on TimeoutException {
      return ComposerCancellationResult.unknown;
    }
    if (operation.tokens.isEmpty) _operations.remove(id);
    if (operation.submitted) return ComposerCancellationResult.submitted;
    if (operation.commitStarted)
      return operation.rejected
          ? ComposerCancellationResult.rejected
          : ComposerCancellationResult.unknown;
    if (operation.startedUploads > 0 && operation.receivedTokens == 0)
      return ComposerCancellationResult.unknown;
    return ComposerCancellationResult.cancelled;
  }
}

final class _UploadOperation {
  final clock = Stopwatch()..start();
  bool cancelled = false;
  bool expired = false;
  bool commitStarted = false;
  bool submitted = false;
  bool rejected = false;
  int startedUploads = 0;
  int receivedTokens = 0;
  final tokens = <String>{};
  final uploads = <HttpClientRequest>{};
  final done = Completer<void>();
  final cancelSignal = Completer<void>();
  Future<void> cleanup = Future.value();
  void abortUploads() {
    if (!cancelSignal.isCompleted) cancelSignal.complete();
    for (final request in uploads.toList()) {
      request.abort();
    }
  }
}
