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
    required this.title,
    required this.text,
    required this.request,
  });

  final OpenTarget target;
  final String paneId, title, text, request;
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
  Future<void> alert(Alert alert, String computer);

  /// Remove the notification of each session that is not in [unread].
  Future<void> keep(Set<String> unread);

  /// Say how a reply went. A null [problem] means that it arrived.
  Future<void> replied(Reply reply, String? problem);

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
      title: text('title'),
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
  Future<void> alert(Alert alert, String computer) {
    final session = alert.session;
    return _channel.invokeMethod('alert', {
      'id': session.id,
      'host': session.host,
      'paneId': session.paneId,
      'title': session.title,
      'kind': session.kind.name,
      'state': alert.text,
      'computer': session.host == 'Local' ? computer : session.host,
    });
  }

  @override
  Future<void> keep(Set<String> unread) =>
      _channel.invokeMethod('keep', unread.toList());

  @override
  Future<void> replied(Reply reply, String? problem) =>
      _channel.invokeMethod('replied', {
        'id': reply.target.id,
        'host': reply.target.host,
        'paneId': reply.paneId,
        'title': reply.title,
        'text': reply.text,
        'problem': problem,
      });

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
