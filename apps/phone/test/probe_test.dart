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
}
