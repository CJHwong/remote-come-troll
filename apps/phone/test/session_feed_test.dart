import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/session_feed.dart';

void main() {
  late HttpServer server;
  late void Function(HttpRequest request) answer;
  final asked = <HttpRequest>[];
  setUp(() async {
    asked.clear();
    server = await HttpServer.bind('127.0.0.1', 0);
    server.listen((request) {
      asked.add(request);
      answer(request);
    });
  });
  tearDown(() => server.close(force: true));

  Future<void> until(bool Function() done) async {
    for (var i = 0; i < 200 && !done(); i++) {
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
    expect(done(), isTrue);
  }

  test(
    'a stream that ends is opened again, with the token in a header',
    () async {
      answer = (request) {
        request.response
          ..headers.contentType = ContentType('text', 'event-stream')
          ..write(': ping\n\nevent: state\ndata: {"n":${asked.length}}\n\n')
          ..close();
      };
      final data = <String>[];
      final links = <Link>[];
      final feed = SessionFeed(
        port: server.port,
        token: () async => 'secret',
        onData: data.add,
        onLink: links.add,
        pause: (_) => const Duration(milliseconds: 10),
      )..start();
      await until(() => data.length >= 2);
      feed.stop();
      expect(data.take(2), ['{"n":1}', '{"n":2}']);
      expect(links.take(3), [Link.up, Link.down, Link.up]);
      expect(asked.first.uri.toString(), '/api/events?brief=1');
      expect(asked.first.headers.value('authorization'), 'Bearer secret');
      final count = asked.length;
      await Future<void>.delayed(const Duration(milliseconds: 60));
      expect(asked.length, lessThanOrEqualTo(count + 1));
    },
  );

  test('a refused phone stops trying', () async {
    answer = (request) => request.response
      ..statusCode = 401
      ..close();
    final links = <Link>[];
    SessionFeed(
      port: server.port,
      token: () async => 'old',
      onData: (_) {},
      onLink: links.add,
      pause: (_) => Duration.zero,
    ).start();
    await until(() => links.isNotEmpty);
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect(links, [Link.refused]);
    expect(asked, hasLength(1));
  });

  test(
    'a poke ends the wait, and the third failure asks for a new forward',
    () async {
      answer = (request) => request.response
        ..statusCode = 503
        ..close();
      var stuck = 0;
      final feed = SessionFeed(
        port: server.port,
        token: () async => 'secret',
        onData: (_) {},
        onLink: (_) {},
        onStuck: () async => stuck++,
        pause: (_) => const Duration(hours: 1),
      )..start();
      for (var i = 1; i <= 3; i++) {
        await until(() => asked.length == i);
        await Future<void>.delayed(const Duration(milliseconds: 40));
        expect(asked, hasLength(i));
        feed.poke();
      }
      feed.stop();
      expect(stuck, 1);
    },
  );

  test('a reply names its session and pane, and reports a refusal', () async {
    Map<String, dynamic>? body;
    var status = 200;
    answer = (request) async {
      body =
          jsonDecode(await utf8.decoder.bind(request).join())
              as Map<String, dynamic>;
      request.response
        ..statusCode = status
        ..write('{"error":"This session has a dialog open."}');
      await request.response.close();
    };
    final port = server.port;
    Future<String?> send() => sendReply(
      port,
      'secret',
      id: 'run',
      host: 'Local',
      paneId: '%1',
      text: 'Go on',
      requestId: 'r1',
    );
    expect(await send(), isNull);
    expect(asked.single.uri.path, '/api/sessions/run/messages');
    expect(asked.single.headers.value('origin'), 'http://127.0.0.1:$port');
    expect(body, {
      'text': 'Go on',
      'expectedHost': 'Local',
      'expectedPaneId': '%1',
      'requestId': 'r1',
    });
    status = 409;
    expect(await send(), 'This session has a dialog open.');
    await server.close(force: true);
    expect(await send(), contains('may not have arrived'));
  });
}
