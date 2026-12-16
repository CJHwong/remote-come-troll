import 'dart:io';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/probe.dart';

void main() {
  test(
    'startup waits for the remote page after the forward starts listening',
    () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));
      var attempts = 0;
      server.listen((request) async {
        attempts++;
        if (attempts == 1) {
          request.response.statusCode = 503;
        } else {
          request.response.headers.contentType = ContentType.json;
          request.response.write(
            '{"ok":true,"service":"rc-troll","protocol":1}',
          );
        }
        await request.response.close();
      });
      expect(await waitForPage(server.port, current: () => true), isTrue);
      expect(attempts, 2);
    },
  );
  test('an unrelated 200 on the reused port is not this product', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    server.listen((request) async {
      request.response.statusCode = 200;
      request.response.write('{"ok":true}');
      await request.response.close();
    });
    expect(await probePage(server.port), isFalse);
  });
  test('cancelled startup skips the probe', () async {
    expect(await waitForPage(1, current: () => false), isFalse);
  });
  test('health reports the server pid and protocol', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    var protocol = 1;
    server.listen((request) async {
      request.response.write(
        '{"ok":true,"service":"rc-troll","protocol":$protocol,"pid":4242}',
      );
      await request.response.close();
    });
    final health = await readHealth(server.port);
    expect(health!.pid, 4242);
    expect(health.compatible, isTrue);
    protocol = 2;
    expect((await readHealth(server.port))!.compatible, isFalse);
    expect(await probePage(server.port), isFalse);
  });
  test(
    'a device token is checked with a bearer request, not a session',
    () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));
      final seen = <String>[];
      server.listen((request) async {
        seen.add('${request.method} ${request.uri.path}');
        final bearer = request.headers.value(HttpHeaders.authorizationHeader);
        final good = bearer == 'Bearer good';
        request.response.statusCode = good ? 200 : 401;
        if (good) {
          request.response.write('{"role":"device","host":"Mac.local"}');
        }
        await request.response.close();
      });
      final accepted = await checkDeviceToken(server.port, 'good');
      expect(accepted.status, 200);
      expect(accepted.host, 'Mac.local');
      final refused = await checkDeviceToken(server.port, 'bad');
      expect(refused.status, 401);
      expect(refused.host, isNull);
      expect(seen, ['GET /api/session', 'GET /api/session']);
      final port = server.port;
      await server.close(force: true);
      expect((await checkDeviceToken(port, 'good')).status, 0);
    },
  );
}
