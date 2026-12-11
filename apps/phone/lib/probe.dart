import 'dart:async';
import 'dart:io';

/// Confirm that the page behind the loopback forward answers.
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
    await response.drain<void>();
    return response.statusCode == HttpStatus.ok;
  }

  try {
    return await check().timeout(timeout);
  } on Object {
    return false;
  } finally {
    client.close(force: true);
  }
}

/// Tailcat can accept a local connection before its remote peer is ready.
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
