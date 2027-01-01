import 'package:flutter/services.dart';

import 'alerts.dart';

/// A session that a person tapped in the notification list.
class OpenTarget {
  const OpenTarget(this.id, this.host);

  final String id, host;
}

/// A reply that a person wrote in a notification.
class Reply {
  const Reply({
    required this.target,
    required this.paneId,
    required this.text,
    required this.request,
  });

  final OpenTarget target;
  final String paneId, text, request;
}

/// A reply that did not arrive for sure. The phone keeps it until the message box of
/// its session has it.
class UnsentReply {
  const UnsentReply({
    required this.request,
    required this.target,
    required this.title,
    required this.text,
  });

  final String request;
  final OpenTarget target;
  final String title, text;
}

/// Android's side of the notifications. Tests replace it.
abstract class Notices {
  void listen({
    required void Function() onOpened,
    required void Function(Reply reply) onReply,
    required void Function() onPoke,
  });

  /// Whether Android lets this app show notifications. It asks the person once.
  Future<bool> allowed();

  /// Show the permanent notification, which keeps the app awake in the background.
  Future<void> live(String title, List<String> lines, String computer);

  /// [endpoint] names the computer, so a reply that fails never reaches another one.
  Future<void> alert(Alert alert, String computer, String endpoint);

  /// Remove the notification of each session that is not in [unread].
  Future<void> keep(Set<String> unread);

  /// Say how a reply went. A null [problem] means that it arrived.
  Future<void> replied(String request, String? problem);

  /// The replies to this computer that did not arrive, without those on their way.
  Future<List<UnsentReply>> unsent(String endpoint);

  /// Delete one of them, and its notification.
  Future<void> discard(String request);

  /// Delete all of them for a computer that was removed.
  Future<void> forget(String endpoint);

  /// The tapped session, once.
  Future<OpenTarget?> takeOpened();

  /// Keep the processor on for a moment, so a lost connection can come back.
  Future<void> awake();

  /// Write a line in the trial log. It never holds a title or a text.
  Future<void> note(String line);
  Future<void> stop();
}

class AndroidNotices implements Notices {
  static const _channel = MethodChannel('remote_come_troll/alerts');

  @override
  void listen({
    required void Function() onOpened,
    required void Function(Reply reply) onReply,
    required void Function() onPoke,
  }) {
    _channel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'opened':
          onOpened();
        case 'poke':
          onPoke();
        case 'reply':
          onReply(_reply(call.arguments as Map<Object?, Object?>));
      }
    });
  }

  Reply _reply(Map<Object?, Object?> values) {
    String text(String key) => values[key] as String? ?? '';
    return Reply(
      target: OpenTarget(text('id'), text('host')),
      paneId: text('paneId'),
      text: text('text'),
      request: text('request'),
    );
  }

  @override
  Future<bool> allowed() async =>
      await _channel.invokeMethod<bool>('allowed') ?? false;

  @override
  Future<void> live(String title, List<String> lines, String computer) =>
      _channel.invokeMethod('live', {
        'title': title,
        'lines': lines,
        'computer': computer,
      });

  @override
  Future<void> alert(Alert alert, String computer, String endpoint) {
    final session = alert.session;
    return _channel.invokeMethod('alert', {
      'id': session.id,
      'host': session.host,
      'endpoint': endpoint,
      'paneId': session.paneId,
      'title': session.title,
      'kind': session.kind.name,
      'state': alert.state,
      'text': alert.text,
      'computer': session.host == 'Local' ? computer : session.host,
    });
  }

  @override
  Future<void> keep(Set<String> unread) =>
      _channel.invokeMethod('keep', unread.toList());

  @override
  Future<void> replied(String request, String? problem) => _channel
      .invokeMethod('replied', {'request': request, 'problem': problem});

  @override
  Future<List<UnsentReply>> unsent(String endpoint) async {
    final rows = await _channel.invokeListMethod<Map<Object?, Object?>>(
      'unsent',
      endpoint,
    );
    return [for (final row in rows ?? const []) _unsent(row)];
  }

  UnsentReply _unsent(Map<Object?, Object?> values) {
    String text(String key) => values[key] as String? ?? '';
    return UnsentReply(
      request: text('request'),
      target: OpenTarget(text('id'), text('host')),
      title: text('title'),
      text: text('text'),
    );
  }

  @override
  Future<void> discard(String request) =>
      _channel.invokeMethod('discard', request);

  @override
  Future<void> forget(String endpoint) =>
      _channel.invokeMethod('forget', endpoint);

  @override
  Future<OpenTarget?> takeOpened() async {
    final values = await _channel.invokeMapMethod<String, String>('takeOpened');
    final id = values?['id'], host = values?['host'];
    return id == null || host == null ? null : OpenTarget(id, host);
  }

  @override
  Future<void> awake() => _channel.invokeMethod('awake');

  @override
  Future<void> note(String line) => _channel.invokeMethod('note', line);

  @override
  Future<void> stop() => _channel.invokeMethod('stop');
}
