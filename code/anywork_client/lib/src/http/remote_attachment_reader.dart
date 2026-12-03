import 'dart:async';
import 'dart:io';

/// The HTTP transport must apply the same source policy as the native backend.
/// Connections are pinned to validated DNS results, with no ambient proxy.
final class RemoteAttachmentReader {
  RemoteAttachmentReader({
    Future<List<InternetAddress>> Function(String)? lookup,
    HttpClient Function()? clientFactory,
    Future<ConnectionTask<Socket>> Function(InternetAddress, int)? connect,
    this.totalTimeout = const Duration(seconds: 45),
  }) : _lookup = lookup ?? InternetAddress.lookup,
       _clientFactory = clientFactory ?? HttpClient.new,
       _connect =
           connect ?? ((address, port) => Socket.startConnect(address, port));

  static const maximumBytes = 50 * 1024 * 1024;
  final Future<List<InternetAddress>> Function(String) _lookup;
  final HttpClient Function() _clientFactory;
  final Future<ConnectionTask<Socket>> Function(InternetAddress, int) _connect;
  final Duration totalTimeout;

  static void validateUrl(Uri url) {
    if (url.scheme != 'https' ||
        url.host.isEmpty ||
        url.userInfo.isNotEmpty ||
        url.hasFragment ||
        url.host.toLowerCase() == 'localhost') {
      throw const FormatException(
        'Attachment URL must be public HTTPS without credentials or fragment',
      );
    }
    final address = InternetAddress.tryParse(url.host);
    if (address != null) validateAddress(address);
  }

  static void validateAddress(InternetAddress address) {
    var bytes = address.rawAddress;
    if (bytes.length == 16 &&
        bytes.take(10).every((byte) => byte == 0) &&
        bytes[10] == 255 &&
        bytes[11] == 255) {
      bytes = bytes.sublist(12);
    }
    final private = bytes.length == 4
        ? bytes[0] == 0 ||
              bytes[0] == 10 ||
              bytes[0] == 127 ||
              bytes[0] >= 224 ||
              bytes[0] == 169 && bytes[1] == 254 ||
              bytes[0] == 172 && bytes[1] >= 16 && bytes[1] <= 31 ||
              bytes[0] == 192 &&
                  (bytes[1] == 168 ||
                      bytes[1] == 0 && (bytes[2] == 0 || bytes[2] == 2)) ||
              bytes[0] == 198 &&
                  (bytes[1] == 18 ||
                      bytes[1] == 19 ||
                      bytes[1] == 51 && bytes[2] == 100) ||
              bytes[0] == 203 && bytes[1] == 0 && bytes[2] == 113 ||
              bytes[0] == 100 && bytes[1] >= 64 && bytes[1] <= 127
        : address.isLoopback ||
              bytes.every((byte) => byte == 0) ||
              bytes[0] == 255 ||
              (bytes[0] & 254) == 252 ||
              bytes[0] == 254 &&
                  ((bytes[1] & 192) == 128 || (bytes[1] & 192) == 192) ||
              bytes[0] == 32 &&
                  bytes[1] == 1 &&
                  (bytes[2] == 13 && bytes[3] == 184 ||
                      bytes[2] == 0 && bytes[3] == 2) ||
              bytes[0] == 1 && bytes.skip(1).take(7).every((byte) => byte == 0);
    if (private)
      throw const FormatException(
        'Attachment URL resolved to a non-public address',
      );
  }

  Stream<List<int>> read(
    String rawUrl, {
    required Future<void> cancelled,
  }) async* {
    var url = Uri.parse(rawUrl);
    final clock = Stopwatch()..start();
    HttpClient? active;
    var expired = false;
    final timer = Timer(totalTimeout, () {
      expired = true;
      active?.close(force: true);
    });
    unawaited(
      cancelled.then((_) {
        expired = true;
        active?.close(force: true);
      }),
    );
    Duration remaining() {
      if (expired || clock.elapsed >= totalTimeout)
        throw TimeoutException('Attachment URL fetch ended');
      return totalTimeout - clock.elapsed;
    }

    Future<T> wait<T>(Future<T> pending) => Future.any<T>([
      pending,
      cancelled.then<T>((_) => throw StateError('Attachment fetch cancelled')),
    ]).timeout(remaining());

    try {
      for (var redirects = 0; redirects <= 3; redirects++) {
        validateUrl(url);
        final addresses = await wait(_lookup(url.host));
        if (addresses.isEmpty)
          throw const FormatException('Attachment URL has no addresses');
        for (final address in addresses) {
          validateAddress(address);
        }
        final client = _clientFactory();
        active = client;
        client.connectionTimeout = const Duration(seconds: 10);
        client.findProxy = (_) => 'DIRECT';
        client.connectionFactory = (uri, _, _) =>
            _connect(addresses.first, uri.port);
        var abandoned = false;
        final opening = client.getUrl(url);
        unawaited(
          opening.then<void>((request) {
            if (abandoned || expired) request.abort();
          }, onError: (Object _, StackTrace _) {}),
        );
        late HttpClientRequest request;
        try {
          request = await wait(opening);
        } catch (_) {
          abandoned = true;
          rethrow;
        }
        if (expired) {
          request.abort();
          throw StateError('Attachment fetch cancelled');
        }
        request.followRedirects = false;
        final response = await wait(request.close());
        if (response.isRedirect) {
          final location = response.headers.value(HttpHeaders.locationHeader);
          if (redirects == 3 || location == null)
            throw const FormatException('Too many attachment redirects');
          url = url.resolve(location);
          request.abort();
          client.close(force: true);
          continue;
        }
        if (response.statusCode < 200 || response.statusCode >= 300) {
          throw HttpException(
            'Attachment download returned ${response.statusCode}',
          );
        }
        if (response.contentLength > maximumBytes)
          throw const FormatException('Remote attachment exceeds 50 MiB');
        var length = 0;
        await for (final chunk in response.timeout(remaining())) {
          remaining();
          length += chunk.length;
          if (length > maximumBytes)
            throw const FormatException('Remote attachment exceeds 50 MiB');
          yield chunk;
        }
        return;
      }
    } finally {
      timer.cancel();
      active?.close(force: true);
      active = null;
    }
  }
}
