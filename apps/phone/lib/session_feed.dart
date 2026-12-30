import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'l10n.dart';

/// How the background stream stands.
enum Link {
  /// The computer answers.
  up,

  /// No answer now. The feed tries again by itself.
  down,

  /// The computer refused this phone. Only a person can fix that, in the app.
  refused,
}

/// The small background stream of one computer. It stays open while the app is hidden
/// and connects again by itself.
class SessionFeed {
  SessionFeed({
    required this.port,
    required this.token,
    required this.onData,
    required this.onLink,
    this.onStuck,
    this.pause = _pause,
  });

  final int port;
  final Future<String?> Function() token;

  /// Gets the data of each frame.
  final void Function(String data) onData;
  final void Function(Link link) onLink;

  /// Runs after each third failure in a row, when the forward itself may be the cause.
  final Future<void> Function()? onStuck;

  /// The wait after so many failures in a row.
  final Duration Function(int failures) pause;

  /// The computer sends a sign of life each 60 s.
  static const silence = Duration(seconds: 150);

  bool _stopped = true;
  HttpClient? _client;
  Completer<void>? _wake;
  DateTime _heard = DateTime.fromMillisecondsSinceEpoch(0);

  static Duration _pause(int failures) =>
      Duration(seconds: min(60, 1 << min(failures, 6)));

  void start() {
    if (!_stopped) return;
    _stopped = false;
    unawaited(_run());
  }

  void stop() {
    _stopped = true;
    _client?.close(force: true);
    _wakeUp();
  }

  /// Something changed outside, such as the network, or the phone woke for a moment.
  /// Timers stop while a phone sleeps, so a wait or a dead stream can outlive its time.
  void poke() {
    _wakeUp();
    if (DateTime.now().difference(_heard) > silence) {
      _client?.close(force: true);
    }
  }

  void _wakeUp() {
    final wake = _wake;
    if (wake != null && !wake.isCompleted) wake.complete();
  }

  Future<void> _run() async {
    var failures = 0;
    while (!_stopped) {
      final link = await _listen(() => failures = 0);
      if (_stopped) return;
      onLink(link);
      if (link == Link.refused) {
        _stopped = true;
        return;
      }
      failures++;
      if (failures % 3 == 0) await _unstick();
      if (_stopped) return;
      final wake = _wake = Completer<void>();
      await wake.future.timeout(pause(failures), onTimeout: () {});
    }
  }

  Future<void> _unstick() async {
    try {
      await onStuck?.call();
    } on Object catch (_) {
      // The next attempt reports the same failure through onLink.
    }
  }

  /// Hold one stream until it ends. Returns why it ended.
  Future<Link> _listen(void Function() opened) async {
    final client = _client = HttpClient()
      ..connectionTimeout = const Duration(seconds: 10);
    try {
      final secret = await token();
      if (secret == null) return Link.refused;
      _heard = DateTime.now();
      final request = await client.getUrl(
        Uri.http('127.0.0.1:$port', '/api/events', {'brief': '1'}),
      );
      request.headers.set(HttpHeaders.authorizationHeader, 'Bearer $secret');
      final response = await request.close().timeout(
        const Duration(seconds: 20),
      );
      if (response.statusCode == 401 || response.statusCode == 403) {
        return Link.refused;
      }
      if (response.statusCode != 200) return Link.down;
      final lines = response
          .timeout(silence)
          .transform(utf8.decoder)
          .transform(const LineSplitter());
      await for (final line in lines) {
        if (_stopped) return Link.down;
        _heard = DateTime.now();
        if (!line.startsWith('data:')) continue;
        opened();
        onLink(Link.up);
        onData(line.substring(5).trimLeft());
      }
      return Link.down;
    } on Object catch (_) {
      // Every cause means the same here: no answer now, so try again later.
      return Link.down;
    } finally {
      client.close(force: true);
    }
  }
}

/// Send a reply from a notification. Returns null when it arrived, or a sentence that
/// says what happened. [requestId] keeps a repeat from being typed twice.
Future<String?> sendReply(
  int port,
  String token, {
  required String id,
  required String host,
  required String paneId,
  required String text,
  required String requestId,
}) async {
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 10);
  try {
    final request = await client.postUrl(
      Uri.http('127.0.0.1:$port', '/api/sessions/$id/messages'),
    );
    request.headers
      ..set(HttpHeaders.authorizationHeader, 'Bearer $token')
      ..set('origin', 'http://127.0.0.1:$port')
      ..contentType = ContentType.json;
    request.write(
      jsonEncode({
        'text': text,
        'expectedHost': host,
        'expectedPaneId': paneId,
        'requestId': requestId,
      }),
    );
    final response = await request.close().timeout(const Duration(seconds: 45));
    final body = await utf8.decoder.bind(response).join();
    if (response.statusCode == 200) return null;
    return _reason(body);
  } on Object catch (_) {
    return L10n.t(
      'The computer did not answer, so the reply may not have arrived.',
    );
  } finally {
    client.close(force: true);
  }
}

String _reason(String body) {
  try {
    final Object? decoded = jsonDecode(body);
    final error = decoded is Map ? decoded['error'] : null;
    if (error is String && error.isNotEmpty) return error;
  } on FormatException {
    // Fall through to the plain sentence.
  }
  return L10n.t('The computer refused the reply.');
}
