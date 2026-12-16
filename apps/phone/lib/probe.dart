import 'dart:async';
import 'dart:convert';
import 'dart:io';

/// What the health route says about the server behind the forward.
class Health {
  const Health({required this.pid, required this.protocol});

  /// The server process. A new pid means a restart, which drops every
  /// browser session because sessions live only in server memory.
  final int pid;
  final int protocol;

  bool get compatible => protocol == 1;
}

/// Read the health document behind the loopback forward. Null means no
/// answer, or an answer from something that is not this product. A bare 200
/// from whatever happens to hold the port after a restart is not enough.
Future<Health?> readHealth(
  int port, {
  Duration timeout = const Duration(seconds: 4),
}) async {
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 2);
  Future<Health?> check() async {
    final request = await client.getUrl(
      Uri.http('127.0.0.1:$port', '/api/health'),
    );
    request.headers.set(HttpHeaders.connectionHeader, 'close');
    final response = await request.close();
    if (response.statusCode != HttpStatus.ok) {
      await response.drain<void>();
      return null;
    }
    final bytes = <int>[];
    await for (final chunk in response) {
      bytes.addAll(chunk);
      // A health document is tiny. Anything larger is a different service.
      if (bytes.length > 4096) return null;
    }
    final body = jsonDecode(utf8.decode(bytes, allowMalformed: true));
    if (body is! Map || body['service'] != 'rc-troll') return null;
    final protocol = body['protocol'];
    final pid = body['pid'];
    if (protocol is! int) return null;
    return Health(pid: pid is int ? pid : 0, protocol: protocol);
  }

  try {
    return await check().timeout(timeout);
  } on Object {
    return null;
  } finally {
    client.close(force: true);
  }
}

/// Confirm that the page behind the loopback forward is this product and
/// speaks the protocol this app knows.
Future<bool> probePage(
  int port, {
  Duration timeout = const Duration(seconds: 4),
}) async {
  final health = await readHealth(port, timeout: timeout);
  return health != null && health.compatible;
}

/// The answer to a token check: the HTTP status, 0 when nothing answered,
/// and the host name the computer reports when it accepts the token.
class TokenCheck {
  const TokenCheck(this.status, {this.host});

  final int status;
  final String? host;
}

/// Ask the server whether [token] is a device token it accepts, without
/// opening a browser session. A pairing is saved only after a 200.
Future<TokenCheck> checkDeviceToken(
  int port,
  String token, {
  Duration timeout = const Duration(seconds: 8),
}) async {
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 4);
  Future<TokenCheck> check() async {
    final request = await client.getUrl(
      Uri.http('127.0.0.1:$port', '/api/session'),
    );
    request.headers.set(HttpHeaders.authorizationHeader, 'Bearer $token');
    request.headers.set(HttpHeaders.connectionHeader, 'close');
    final response = await request.close();
    final body = await utf8.decoder.bind(response).join();
    if (response.statusCode != 200) return TokenCheck(response.statusCode);
    return TokenCheck(200, host: _hostOf(body));
  }

  try {
    return await check().timeout(timeout);
  } on Object {
    return const TokenCheck(0);
  } finally {
    client.close(force: true);
  }
}

/// The host field of a session answer. An older server sends none, and the
/// phone then keeps the plain label.
String? _hostOf(String body) {
  try {
    final Object? decoded = jsonDecode(body);
    final host = decoded is Map ? decoded['host'] : null;
    return host is String ? host : null;
  } on FormatException {
    return null;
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
