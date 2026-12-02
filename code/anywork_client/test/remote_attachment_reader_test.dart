import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:anywork_client/src/http/remote_attachment_reader.dart';
import 'package:test/test.dart';

final class _Headers implements HttpHeaders {
  _Headers(this.location);
  final String? location;
  @override
  String? value(String name) =>
      name == HttpHeaders.locationHeader ? location : null;
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

final class _Response extends Stream<List<int>> implements HttpClientResponse {
  _Response({
    this.statusCode = 200,
    this.contentLength = -1,
    this.location,
    Stream<List<int>>? body,
  }) : body = body ?? const Stream.empty();
  @override
  final int statusCode;
  @override
  final int contentLength;
  final String? location;
  final Stream<List<int>> body;
  @override
  bool get isRedirect => statusCode == 302;
  @override
  HttpHeaders get headers => _Headers(location);
  @override
  StreamSubscription<List<int>> listen(
    void Function(List<int>)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) => body.listen(
    onData,
    onError: onError,
    onDone: onDone,
    cancelOnError: cancelOnError,
  );
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

final class _Request implements HttpClientRequest {
  _Request(this.response);
  final _Response response;
  bool aborted = false;
  @override
  bool followRedirects = true;
  @override
  Future<HttpClientResponse> close() async => response;
  @override
  void abort([Object? exception, StackTrace? stackTrace]) => aborted = true;
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

final class _Client implements HttpClient {
  _Client(this.response, {this.openGate});
  final _Response response;
  final Completer<void>? openGate;
  final opened = <Uri>[];
  bool closed = false;
  @override
  Duration? connectionTimeout;
  String Function(Uri)? proxy;
  Future<ConnectionTask<Socket>> Function(Uri, String?, int?)? factory;
  @override
  set findProxy(String Function(Uri)? value) => proxy = value;
  @override
  set connectionFactory(
    Future<ConnectionTask<Socket>> Function(Uri, String?, int?)? value,
  ) => factory = value;
  @override
  Future<HttpClientRequest> getUrl(Uri url) async {
    opened.add(url);
    await openGate?.future;
    return _Request(response);
  }

  @override
  void close({bool force = false}) => closed = true;
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  Future<void> consume(
    RemoteAttachmentReader reader,
    String url, {
    Future<void>? cancelled,
  }) => reader
      .read(url, cancelled: cancelled ?? Completer<void>().future)
      .drain<void>();
  final public = InternetAddress('8.8.8.8');
  for (final url in [
    'http://example.org/a',
    'https://localhost/a',
    'https://127.0.0.1/a',
    'https://[::1]/a',
    'https://169.254.169.254/a',
    'https://user:password@example.org/a',
    'https://example.org/a#fragment',
  ]) {
    test('remote policy rejects $url before DNS or connection', () async {
      final reader = RemoteAttachmentReader(
        lookup: (_) => throw StateError('must not resolve'),
      );
      await expectLater(consume(reader, url), throwsFormatException);
    });
  }
  test('mixed DNS answers reject the whole result before connection', () async {
    var clients = 0;
    final reader = RemoteAttachmentReader(
      lookup: (_) async => [public, InternetAddress('10.0.0.1')],
      clientFactory: () {
        clients++;
        return _Client(_Response());
      },
    );
    await expectLater(
      consume(reader, 'https://example.org/a'),
      throwsFormatException,
    );
    expect(clients, 0);
  });
  test('public stream uses DIRECT and a pinned connection factory, with redirects disabled', () async {
    final client = _Client(_Response(body: Stream.value([1, 2, 3])));
    var lookups = 0;
    InternetAddress? connectedAddress;
    int? connectedPort;
    final reader = RemoteAttachmentReader(
      lookup: (_) async {
        lookups++;
        return [public];
      },
      clientFactory: () => client,
      connect: (address, port) async {
        connectedAddress = address;
        connectedPort = port;
        return ConnectionTask.fromSocket(Completer<Socket>().future, () {});
      },
    );
    expect(
      await reader
          .read('https://example.org/a', cancelled: Completer<void>().future)
          .expand((x) => x)
          .toList(),
      [1, 2, 3],
    );
    expect(client.proxy!(Uri.parse('https://example.org')), 'DIRECT');
    expect(client.factory, isNotNull);
    await client.factory!(
      Uri.parse('https://rebound.example:8443'),
      '127.0.0.1',
      3128,
    );
    expect(connectedAddress, same(public));
    expect(connectedPort, 8443);
    expect(lookups, 1);
    expect(client.closed, isTrue);
  });
  test(
    'redirect destinations are validated before another connection',
    () async {
      final client = _Client(
        _Response(statusCode: 302, location: 'https://10.0.0.1/private'),
      );
      final reader = RemoteAttachmentReader(
        lookup: (_) async => [public],
        clientFactory: () => client,
      );
      await expectLater(
        consume(reader, 'https://example.org/a'),
        throwsFormatException,
      );
      expect(client.opened, hasLength(1));
      expect(client.closed, isTrue);
    },
  );
  test('at most three redirects are followed', () async {
    final clients = <_Client>[];
    final reader = RemoteAttachmentReader(
      lookup: (_) async => [public],
      clientFactory: () {
        final client = _Client(_Response(statusCode: 302, location: '/next'));
        clients.add(client);
        return client;
      },
    );
    await expectLater(
      consume(reader, 'https://example.org/a'),
      throwsFormatException,
    );
    expect(clients, hasLength(4));
    expect(clients.every((client) => client.closed), isTrue);
  });
  for (final header in [true, false]) {
    test('50 MiB limit applies to ${header ? 'header' : 'stream'}', () async {
      final client = _Client(
        _Response(
          contentLength: header ? RemoteAttachmentReader.maximumBytes + 1 : -1,
          body: (() async* {
            final chunk = Uint8List(1024 * 1024);
            for (var i = 0; i < 51; i++) {
              yield chunk;
            }
          })(),
        ),
      );
      final reader = RemoteAttachmentReader(
        lookup: (_) async => [public],
        clientFactory: () => client,
      );
      await expectLater(
        consume(reader, 'https://example.org/a'),
        throwsFormatException,
      );
      expect(client.closed, isTrue);
    });
  }
  test('total deadline closes a request waiting for headers', () async {
    final client = _Client(_Response(), openGate: Completer<void>());
    final reader = RemoteAttachmentReader(
      lookup: (_) async => [public],
      clientFactory: () => client,
      totalTimeout: const Duration(milliseconds: 30),
    );
    await expectLater(
      consume(reader, 'https://example.org/a'),
      throwsA(isA<TimeoutException>()),
    );
    expect(client.closed, isTrue);
    client.openGate!.complete();
  });
  test('cancellation interrupts pending DNS resolution without opening a connection', () async {
    final lookup = Completer<List<InternetAddress>>();
    final entered = Completer<void>();
    final cancel = Completer<void>();
    final reader = RemoteAttachmentReader(
      lookup: (_) {
        entered.complete();
        return lookup.future;
      },
      clientFactory: () => throw StateError('cancelled DNS must not connect'),
    );
    final rejected = expectLater(
      consume(reader, 'https://example.org/a', cancelled: cancel.future),
      throwsStateError,
    );
    await entered.future;
    cancel.complete();
    await rejected;
    lookup.complete([public]);
  });
}
