import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/composer_http.dart';
import 'package:anywork_client/models.dart';
import 'package:test/test.dart';

AttachmentRef _bytes(String id, List<int> bytes) => AttachmentRef(
  id: id,
  filename: '$id 文件.png',
  modality: AttachmentModalityView.image,
  mediaType: 'image/png',
  source: AttachmentSource.bytes('$id 文件.png', Uint8List.fromList(bytes)),
);

final class _DelayedOpenClient implements HttpClient {
  _DelayedOpenClient(this.delegate);
  final HttpClient delegate;
  final entered = Completer<void>();
  final release = Completer<void>();
  @override
  Future<HttpClientRequest> openUrl(String method, Uri url) async {
    final request = await delegate.openUrl(method, url);
    if (method == 'PUT' && url.path.endsWith('/1')) {
      entered.complete();
      await release.future;
    }
    return request;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw StateError('Unexpected HTTP use');
}

void main() {
  test('oversized control requests fail before a POST is opened', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final http = HttpClient();
    addTearDown(() async {
      http.close(force: true);
      await server.close(force: true);
    });
    var requests = 0;
    server.listen((request) async {
      requests++;
      await request.response.close();
    });
    final composer = ComposerHttpClient(
      baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
      client: http,
    );
    await expectLater(
      composer.submitPrompt(
        'thread',
        StudioPromptInput(
          inputId: 'large-json',
          text: 'x' * ComposerHttpClient.maxControlBytes,
          attachments: const [],
        ),
        expectedModelRouteRevision: 1,
      ),
      throwsFormatException,
    );
    expect(requests, 0);
  });

  test('an unanswered dispatched POST has a bounded deadline and remains an unknown cancellation outcome', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final http = HttpClient();
    addTearDown(() async {
      http.close(force: true);
      await server.close(force: true);
    });
    final entered = Completer<void>();
    server.listen((request) async {
      try {
        await request.drain<void>();
        entered.complete();
      } on HttpException {
        // The deliberately unanswered request is aborted at its deadline.
      } on SocketException {
        // The client owns cancellation of this connection.
      }
    });
    final composer = ComposerHttpClient(
      baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
      client: http,
      operationTimeout: const Duration(seconds: 2),
      requestTimeout: const Duration(seconds: 5),
    );
    final rejected = expectLater(
      composer.submitPrompt(
        'thread',
        const StudioPromptInput(
          inputId: 'timeout',
          text: 'unknown',
          attachments: [],
        ),
        expectedModelRouteRevision: 1,
      ),
      throwsA(isA<TimeoutException>()),
    );
    await entered.future.timeout(const Duration(seconds: 4));
    final cancel = composer.cancelComposerOperation('timeout');
    await rejected;
    expect(await cancel, ComposerCancellationResult.unknown);
  });

  test('PUT 0 cancellation cannot dispatch a delayed PUT 1 after DELETE and leaves no server staging', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final http = HttpClient();
    final delayed = _DelayedOpenClient(http);
    addTearDown(() async {
      http.close(force: true);
      await server.close(force: true);
    });
    final staged = <String>{};
    final trace = <String>[];
    server.listen((request) async {
      final body = await utf8.decoder.bind(request).join();
      if (request.method == 'PUT') {
        final slot = request.uri.pathSegments.last;
        trace.add('PUT $slot');
        staged.add('token-$slot');
        request.response.write(jsonEncode({'sourceRef': 'token-$slot'}));
      } else if (request.method == 'DELETE') {
        final token = (jsonDecode(body) as Map)['sourceRef'];
        trace.add('DELETE $token');
        if (staged.contains(token)) {
          staged.clear();
          request.response.statusCode = 204;
        } else {
          request.response.statusCode = 404;
        }
      } else {
        fail('Cancelled operation must never commit');
      }
      await request.response.close();
    });
    final composer = ComposerHttpClient(
      baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
      client: delayed,
    );
    final sending = composer.submitPrompt(
      'thread',
      StudioPromptInput(
        inputId: 'race',
        text: '',
        attachments: [
          _bytes('zero', [1]),
          _bytes('one', [2]),
        ],
      ),
      expectedModelRouteRevision: 1,
    );
    final failed = expectLater(sending, throwsStateError);
    await delayed.entered.future;
    final cancelling = composer.cancelComposerOperation('race');
    delayed.release.complete();
    await failed;
    expect(await cancelling, ComposerCancellationResult.cancelled);
    expect(trace, ['PUT 0', 'DELETE token-0']);
    expect(staged, isEmpty);
  });

  test(
    'no-attachment POST cancellation reports the observed submitted outcome',
    () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      final http = HttpClient();
      addTearDown(() async {
        http.close(force: true);
        await server.close(force: true);
      });
      final entered = Completer<void>();
      final release = Completer<void>();
      final methods = <String>[];
      server.listen((request) async {
        methods.add(request.method);
        await request.drain<void>();
        entered.complete();
        await release.future;
        request.response.write('{"accepted":true}');
        await request.response.close();
      });
      final composer = ComposerHttpClient(
        baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
        client: http,
      );
      final send = composer.submitPrompt(
        'thread',
        const StudioPromptInput(
          inputId: 'text-only',
          text: 'hello',
          attachments: [],
        ),
        expectedModelRouteRevision: 1,
      );
      await entered.future;
      final cancel = composer.cancelComposerOperation('text-only');
      release.complete();
      expect(await send, {'accepted': true});
      expect(await cancel, ComposerCancellationResult.submitted);
      expect(methods, ['POST']);
    },
  );

  test('control response bodies are bounded', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final http = HttpClient();
    addTearDown(() async {
      http.close(force: true);
      await server.close(force: true);
    });
    server.listen((request) async {
      await request.drain<void>();
      request.response.add(Uint8List(ComposerHttpClient.maxControlBytes + 1));
      try {
        await request.response.close();
      } on SocketException {
        /* reader rejected body */
      }
    });
    final composer = ComposerHttpClient(
      baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
      client: http,
    );
    await expectLater(
      composer.submitPrompt(
        'thread',
        const StudioPromptInput(
          inputId: 'large-response',
          text: 'hello',
          attachments: [],
        ),
        expectedModelRouteRevision: 1,
      ),
      throwsA(isA<FormatException>()),
    );
  });

  test('a local file changed during streamed upload fails, cleans earlier slots and keeps the source', () async {
    final directory = await Directory.systemTemp.createTemp(
      'http-file-version-',
    );
    final file = File('${directory.path}/large.bin');
    final handle = await file.open(mode: FileMode.write);
    await handle.truncate(16 * 1024 * 1024);
    await handle.close();
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final http = HttpClient();
    addTearDown(() async {
      http.close(force: true);
      await server.close(force: true);
      await directory.delete(recursive: true);
    });
    var deletes = 0;
    var commits = 0;
    final changed = Completer<void>();
    server.listen((request) async {
      if (request.method == 'PUT' && request.uri.path.endsWith('/1')) {
        var first = true;
        try {
          await for (final chunk in request) {
            if (first) {
              first = false;
              await file.setLastModified(DateTime.utc(2001));
              changed.complete();
            }
            expect(chunk, isNotEmpty);
          }
        } on HttpException {
          /* client rejects the changing source */
        } on SocketException {
          /* cancelled upload body */
        }
        try {
          await request.response.close();
        } on SocketException {
          /* aborted */
        }
      } else {
        await request.drain<void>();
        if (request.method == 'PUT') {
          request.response.write('{"sourceRef":"file-token"}');
        } else if (request.method == 'DELETE') {
          deletes++;
          request.response.statusCode = 204;
        } else {
          commits++;
        }
        await request.response.close();
      }
    });
    final input = StudioPromptInput(
      inputId: 'changed-file',
      text: 'keep draft',
      attachments: [
        _bytes('first', [1]),
        AttachmentRef(
          id: 'file',
          filename: 'large.bin',
          modality: AttachmentModalityView.file,
          mediaType: 'application/octet-stream',
          source: AttachmentSource.localFile(file.path),
        ),
      ],
    );
    final composer = ComposerHttpClient(
      baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
      client: http,
    );
    await expectLater(
      composer.submitPrompt('thread', input, expectedModelRouteRevision: 1),
      throwsA(isA<FileSystemException>()),
    );
    expect(changed.isCompleted, isTrue);
    expect(deletes, 1);
    expect(commits, 0);
    expect(await file.exists(), isTrue);
    expect(input.text, 'keep draft');
    expect(input.attachments, hasLength(2));
  });

  test(
    'a failed cleanup retains its token for explicit cancellation retry',
    () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      final http = HttpClient();
      addTearDown(() async {
        http.close(force: true);
        await server.close(force: true);
      });
      var deletes = 0;
      server.listen((request) async {
        final body = await utf8.decoder.bind(request).join();
        switch (request.method) {
          case 'PUT':
            request.response.write('{"sourceRef":"retained-token"}');
          case 'POST':
            request.response.statusCode = 409;
            request.response.write('rejected');
          case 'DELETE':
            expect(jsonDecode(body), {'sourceRef': 'retained-token'});
            deletes++;
            request.response.statusCode = deletes == 1 ? 503 : 204;
        }
        await request.response.close();
      });
      final composer = ComposerHttpClient(
        baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
        client: http,
      );
      await expectLater(
        composer.submitPrompt(
          'thread',
          StudioPromptInput(
            inputId: 'cleanup',
            text: '',
            attachments: [
              _bytes('one', [1]),
            ],
          ),
          expectedModelRouteRevision: 1,
        ),
        throwsA(
          isA<ComposerHttpCleanupFailure>()
              .having(
                (failure) => failure.cause,
                'original failure',
                isA<ComposerHttpException>(),
              )
              .having(
                (failure) => failure.cleanupError,
                'cleanup failure',
                isA<ComposerHttpException>(),
              ),
        ),
      );
      expect(
        await composer.cancelComposerOperation('cleanup'),
        ComposerCancellationResult.rejected,
      );
      expect(deletes, 2);
      expect(
        await composer.cancelComposerOperation('cleanup'),
        ComposerCancellationResult.notFound,
      );
    },
  );

  for (final failure in ['none', 'commit', 'second upload']) {
    test(
      'HTTP streams ordered sources and cleans partial uploads: $failure',
      () async {
        final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
        final http = HttpClient();
        addTearDown(() async {
          http.close(force: true);
          await server.close(force: true);
        });
        final calls = <(String, String)>[];
        final uploaded = <List<int>>[];
        Object? submitted;
        final deleted = <Object?>[];
        server.listen((request) async {
          calls.add((request.method, request.uri.path));
          if (request.method == 'PUT') {
            expect(request.uri.queryParameters['filename'], endsWith('文件.png'));
            uploaded.add(
              await request.fold<List<int>>(
                [],
                (all, chunk) => all..addAll(chunk),
              ),
            );
            if (failure == 'second upload' && uploaded.length == 2) {
              request.response.statusCode = 413;
              request.response.write('slot budget exceeded');
            } else {
              request.response.write(
                jsonEncode({'sourceRef': 'token-${uploaded.length}'}),
              );
            }
          } else {
            final body = jsonDecode(await utf8.decoder.bind(request).join());
            if (request.method == 'POST') {
              submitted = body;
              request.response.statusCode = failure == 'commit' ? 409 : 200;
              request.response.write(
                failure == 'commit' ? 'route changed' : '{"accepted":true}',
              );
            } else {
              deleted.add(body);
              request.response.statusCode = 204;
            }
          }
          await request.response.close();
        });
        final composer = ComposerHttpClient(
          baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
          client: http,
        );
        final input = StudioPromptInput(
          inputId: 'operation-a',
          text: 'hello',
          attachments: [
            _bytes('one', [1, 2]),
            _bytes('two', [3, 4]),
          ],
        );
        final send = composer.submitPrompt(
          'thread',
          input,
          expectedModelRouteRevision: 7,
        );
        if (failure == 'none') {
          expect(await send, {'accepted': true});
          expect(calls.map((call) => call.$1), ['PUT', 'PUT', 'POST']);
          expect(deleted, isEmpty);
        } else {
          await expectLater(send, throwsA(isA<ComposerHttpException>()));
          expect(calls.last.$1, 'DELETE');
          expect(
            deleted,
            contains(
              equals({
                'sourceRef': failure == 'commit' ? 'token-2' : 'token-1',
              }),
            ),
          );
        }
        expect(uploaded, [
          [1, 2],
          [3, 4],
        ]);
        if (failure != 'second upload') {
          expect(submitted, {
            'input': {
              'inputId': 'operation-a',
              'text': 'hello',
              'attachments': [
                {'kind': 'sourceRef', 'sourceRef': 'token-1'},
                {'kind': 'sourceRef', 'sourceRef': 'token-2'},
              ],
            },
            'expectedModelRouteRevision': 7,
          });
        } else {
          expect(submitted, isNull);
        }
      },
    );
  }

  test(
    'cancellation waits for a late upload token, deletes it and never commits',
    () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      final http = HttpClient();
      addTearDown(() async {
        http.close(force: true);
        await server.close(force: true);
      });
      final enteredUpload = Completer<void>();
      final releaseUpload = Completer<void>();
      final methods = <String>[];
      server.listen((request) async {
        methods.add(request.method);
        await request.drain<void>();
        if (request.method == 'PUT') {
          enteredUpload.complete();
          await releaseUpload.future;
          request.response.write('{"sourceRef":"late-token"}');
        } else {
          request.response.statusCode = 204;
        }
        await request.response.close();
      });
      final composer = ComposerHttpClient(
        baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
        client: http,
      );
      final sending = composer.submitPrompt(
        'thread',
        StudioPromptInput(
          inputId: 'cancel-me',
          text: '',
          attachments: [
            _bytes('one', [1]),
          ],
        ),
        expectedModelRouteRevision: 1,
      );
      final failed = expectLater(sending, throwsStateError);
      await enteredUpload.future;
      final cancellation = composer.cancelComposerOperation('cancel-me');
      releaseUpload.complete();
      await failed;
      expect(await cancellation, ComposerCancellationResult.unknown);
      expect(methods, ['PUT']);
    },
  );

  for (final domain in AttachmentDomain.values) {
    final expectedRun = domain == AttachmentDomain.host
        ? AcpRunIdView(instance: BigInt.from(8), sequence: BigInt.from(12))
        : null;
    test(
      'ACP HTTP submits sourceRefs and decodes the ${domain.name} location receipt',
      () async {
        final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
        final http = HttpClient();
        addTearDown(() async {
          http.close(force: true);
          await server.close(force: true);
        });
        server.listen((request) async {
          if (request.method == 'PUT') {
            await request.drain<void>();
            request.response.write('{"sourceRef":"opaque"}');
          } else {
            expect(request.uri.path, '/api/v1/acp/sessions/submit-composer');
            final body = jsonDecode(
              await utf8.decoder.bind(request).join(),
            ) as Map<String, dynamic>;
            expect(body['operationId'], 'acp-op');
            if (expectedRun == null) {
              expect(body, isNot(contains('expectedActiveRun')));
            } else {
              expect(body['expectedActiveRun'], {
                'instance': 8,
                'sequence': 12,
              });
            }
            expect(body['attachments'], [
              {'kind': 'sourceRef', 'sourceRef': 'opaque'},
            ]);
            request.response.write(
              jsonEncode({
                'operationId': 'acp-op',
                'targetInstance': 91,
                'run': {'instance': 8, 'sequence': 1},
                'submittedPresentation': [
                  {
                    'slot': 0,
                    'filename': 'one.png',
                    'mediaType': 'image/png',
                    'delivery': 'locationText',
                    'fallbackReason': 'budget',
                    'previewAttachmentId': null,
                    'domain': domain.name,
                    'location': '/${domain.name}/one.png',
                  },
                ],
              }),
            );
          }
          await request.response.close();
        });
        final composer = ComposerHttpClient(
          baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
          client: http,
        );
        final receipt = await composer.submitComposer(
          AcpComposerRequest(
            operationId: 'acp-op',
            expectedActiveRun: expectedRun,
            text: 'hello',
            attachments: [
              _bytes('one', [1]),
            ],
            target: AcpSessionTargetView(
              sessionId: 's',
              agentId: 'a',
              threadId: 't',
              instance: BigInt.from(91),
            ),
          ),
        );
        expect(receipt.targetInstance, BigInt.from(91));
        expect(receipt.run.instance, BigInt.from(8));
        expect(receipt.submittedPresentation.single.domain, domain);
        expect(
          receipt.submittedPresentation.single.location,
          '/${domain.name}/one.png',
        );
        expect(
          receipt.submittedPresentation.single.delivery,
          AcpAttachmentDelivery.locationText,
        );
        expect(
          receipt.submittedPresentation.single.fallbackReason,
          AcpAttachmentFallbackReason.budget,
        );
      },
    );
  }
}
