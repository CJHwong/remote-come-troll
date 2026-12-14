import 'dart:async';
import 'dart:convert';
import 'dart:io';

/// Confirm that the page behind the loopback forward is this product. A bare
/// 200 from whatever happens to hold the port after a restart is not enough.
Future<bool> probePage(
  int port, {
  Duration timeout = const Duration(seconds: 4),
}) async {
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 2);
  Future<bool> check() async {
    final request = await client.getUrl(
      Uri.http('127.0.0.1:$port', '/api/health'),
    );
    request.headers.set(HttpHeaders.connectionHeader, 'close');
    final response = await request.close();
    if (response.statusCode != HttpStatus.ok) {
      await response.drain<void>();
      return false;
    }
    final bytes = <int>[];
    await for (final chunk in response) {
      bytes.addAll(chunk);
      // A health document is tiny. Anything larger is a different service.
      if (bytes.length > 4096) return false;
    }
    final body = jsonDecode(utf8.decode(bytes, allowMalformed: true));
    return body is Map &&
        body['service'] == 'rc-troll' &&
        body['protocol'] == 1;
  }

  try {
    return await check().timeout(timeout);
  } on Object {
    return false;
  } finally {
    client.close(force: true);
  }
}

/// The local listener can accept before the remote peer answers.
Future<bool> waitForPage(int port, {required bool Function() current}) async {
  const budget = Duration(seconds: 30);
  const attempt = Duration(seconds: 4);
  const interval = Duration(milliseconds: 300);
  final clock = Stopwatch()..start();
  while (current() && clock.elapsed < budget) {
    final left = budget - clock.elapsed;
    if (await probePage(port, timeout: left < attempt ? left : attempt)) {
      return true;
    }
    if (!current() || clock.elapsed + interval >= budget) break;
    await Future<void>.delayed(interval);
  }
  return false;
}
