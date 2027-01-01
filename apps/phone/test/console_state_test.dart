import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/console_state.dart';
import 'package:remote_come_troll_phone/probe.dart';

void main() {
  late List<String> sent;
  late String? stored;
  late DateTime now;
  ConsoleSession session() => ConsoleSession(
    token: () async => stored,
    authenticate: (token) async => sent.add(token),
    clock: () => now,
  );

  setUp(() {
    sent = [];
    stored = 'token-a';
    now = DateTime(2026, 12, 16, 9);
  });

  test(
    'auth-expired renews with the stored token and returns to ready',
    () async {
      final console = session()..pageLoaded();
      await console.message('{"type":"auth-expired"}');
      expect(console.state, ConsoleState.authenticating);
      expect(sent, ['token-a']);
      await console.message('{"type":"auth-ok"}');
      expect(console.state, ConsoleState.ready);
    },
  );

  test('a renewal refused with 401 is revoked and never retried', () async {
    final console = session()..pageLoaded();
    await console.message('{"type":"auth-expired"}');
    await console.message('{"type":"auth-failed","status":401}');
    expect(console.state, ConsoleState.revoked);
    now = now.add(const Duration(minutes: 5));
    await console.message('{"type":"auth-expired"}');
    await console.health(const Health(pid: 9, protocol: 1));
    await console.health(const Health(pid: 10, protocol: 1));
    expect(sent, ['token-a']);
    expect(console.state, ConsoleState.revoked);
  });

  testWidgets('a 403, a 429 or no answer is tried again, then asks', (
    tester,
  ) async {
    for (final status in [403, 429, 0]) {
      sent.clear();
      final console = session()..pageLoaded();
      await console.message('{"type":"auth-expired"}');
      for (final wait in ConsoleSession.retryWaits) {
        await console.message('{"type":"auth-failed","status":$status}');
        expect(console.state, ConsoleState.authenticating);
        final before = sent.length;
        // The page can report the same lost session during the wait.
        await console.message('{"type":"auth-expired"}');
        expect(sent.length, before);
        await tester.pump(wait);
        expect(sent.length, before + 1);
      }
      await console.message('{"type":"auth-failed","status":$status}');
      expect(console.state, ConsoleState.authExpired);
      await console.retry();
      expect(sent.length, ConsoleSession.retryWaits.length + 2);
      console.dispose();
    }
  });

  testWidgets('a return to the app signs in again, but not when revoked', (
    tester,
  ) async {
    final console = session()..pageLoaded();
    await console.resumed();
    expect(sent, isEmpty);
    await console.message('{"type":"auth-expired"}');
    await console.message('{"type":"auth-failed","status":0}');
    await console.resumed();
    expect(sent.length, 2);
    await tester.pump(ConsoleSession.answerTimeout);
    expect(console.state, ConsoleState.authExpired);
    await console.resumed();
    expect(sent.length, 3);
    await console.message('{"type":"auth-failed","status":401}');
    await console.resumed();
    expect(console.state, ConsoleState.revoked);
    expect(sent.length, 3);
    console.dispose();
  });

  test('a new server pid renews the session before the page notices', () async {
    final console = session()..pageLoaded();
    await console.health(const Health(pid: 100, protocol: 1));
    expect(sent, isEmpty);
    await console.health(null);
    expect(console.state, ConsoleState.reconnecting);
    await console.health(const Health(pid: 200, protocol: 1));
    expect(sent, ['token-a']);
    // The page reports the same lost session while the renewal runs.
    await console.message('{"type":"auth-expired"}');
    expect(sent, ['token-a']);
    await console.message('{"type":"auth-ok"}');
    expect(console.state, ConsoleState.ready);
  });

  testWidgets('a session that is lost after each renewal stops the loop', (
    tester,
  ) async {
    final console = session()..pageLoaded();
    await console.message('{"type":"auth-expired"}');
    for (final wait in ConsoleSession.retryWaits) {
      await console.message('{"type":"auth-ok"}');
      now = now.add(const Duration(seconds: 1));
      await console.message('{"type":"auth-expired"}');
      expect(console.state, ConsoleState.authenticating);
      await tester.pump(wait);
    }
    await console.message('{"type":"auth-ok"}');
    now = now.add(const Duration(seconds: 1));
    await console.message('{"type":"auth-expired"}');
    expect(console.state, ConsoleState.authExpired);
    expect(sent.length, ConsoleSession.retryWaits.length + 1);
    console.dispose();
  });

  test('renewal reads the token at each use', () async {
    final console = session()..pageLoaded();
    stored = 'token-new';
    await console.message('{"type":"auth-expired"}');
    expect(sent, ['token-new']);
  });

  test('no stored token means pairing again', () async {
    stored = null;
    final console = session()..pageLoaded();
    await console.message('{"type":"auth-expired"}');
    expect(console.state, ConsoleState.repairRequired);
    expect(sent, isEmpty);
  });

  test('another protocol is an incompatible version', () async {
    final console = session()..pageLoaded();
    await console.health(const Health(pid: 1, protocol: 2));
    expect(console.state, ConsoleState.incompatibleVersion);
  });

  testWidgets('a page that never answers leaves authenticating', (
    tester,
  ) async {
    final console = session()..pageLoaded();
    await console.message('{"type":"auth-expired"}');
    expect(console.state, ConsoleState.authenticating);
    await tester.pump(
      ConsoleSession.answerTimeout + const Duration(seconds: 1),
    );
    expect(console.state, ConsoleState.authExpired);
    console.dispose();
  });

  test('plain bridge messages are ignored', () async {
    final console = session()..pageLoaded();
    await console.message('connection');
    expect(console.state, ConsoleState.ready);
  });

  test('refusal text maps to revoked or pairing again', () {
    expect(refusalState('device not enrolled'), ConsoleState.revoked);
    expect(
      refusalState('The pairing code is wrong or has expired.'),
      ConsoleState.repairRequired,
    );
    expect(
      refusalState('This device is not enrolled. Scan a new pairing code.'),
      ConsoleState.repairRequired,
    );
    expect(refusalState('the computer did not answer in time'), isNull);
    expect(refusalState(null), isNull);
    expect(refusalMessage(ConsoleState.revoked), contains('new pairing code'));
  });

  test('a lost server with a refusal is revoked, not offline', () async {
    String? refused;
    final console = ConsoleSession(
      token: () async => stored,
      authenticate: (token) async => sent.add(token),
      refusal: () async => refused,
    )..pageLoaded();
    await console.health(null);
    expect(console.state, ConsoleState.reconnecting);
    refused = 'device not enrolled';
    await console.health(null);
    expect(console.state, ConsoleState.revoked);
    await console.health(const Health(pid: 3, protocol: 1));
    await console.health(const Health(pid: 4, protocol: 1));
    expect(sent, isEmpty);
  });

  test('an older library without refusals stays offline', () async {
    final console = ConsoleSession(
      token: () async => stored,
      authenticate: (token) async => sent.add(token),
      refusal: () async => throw StateError('no symbol'),
    )..pageLoaded();
    await console.health(null);
    expect(console.state, ConsoleState.reconnecting);
  });

  test(
    'a page with no session at all renews instead of showing revoked',
    () async {
      final console = session()..pageLoaded();
      await console.message('{"type":"auth-missing"}');
      expect(sent, ['token-a']);
      expect(console.state, ConsoleState.authenticating);
    },
  );

  testWidgets('a page load during a renewal keeps the new page ready', (
    tester,
  ) async {
    final console = session()..pageLoaded();
    await console.message('{"type":"auth-expired"}');
    console.pageLoaded();
    await tester.pump(
      ConsoleSession.answerTimeout + const Duration(seconds: 1),
    );
    expect(console.state, ConsoleState.ready);
    now = now.add(const Duration(minutes: 1));
    await console.message('{"type":"auth-expired"}');
    expect(sent, ['token-a', 'token-a']);
    console.dispose();
  });

  test('a cleared version mismatch returns to ready', () async {
    final console = session()..pageLoaded();
    await console.health(const Health(pid: 1, protocol: 2));
    await console.health(const Health(pid: 1, protocol: 1));
    expect(console.state, ConsoleState.ready);
  });

  test('auth messages from another page are ignored', () async {
    var trusted = false;
    final console = ConsoleSession(
      token: () async => stored,
      authenticate: (token) async => sent.add(token),
      trusted: () async => trusted,
    )..pageLoaded();
    await console.message('{"type":"auth-failed","status":401}');
    await console.message('{"type":"auth-expired"}');
    expect(console.state, ConsoleState.ready);
    expect(sent, isEmpty);
    trusted = true;
    await console.message('{"type":"auth-expired"}');
    expect(sent, ['token-a']);
  });
}
