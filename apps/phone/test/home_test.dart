import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/browser_page.dart';
import 'package:remote_come_troll_phone/connections.dart';
import 'package:remote_come_troll_phone/home.dart';
import 'package:remote_come_troll_phone/notices.dart';
import 'package:remote_come_troll_phone/pairing.dart';
import 'package:remote_come_troll_phone/probe.dart';

import 'support.dart';

/// Drives HomePage with the real connection store over a map, a fake pipe,
/// and a plain console in place of the WebView.
class Harness {
  Harness(this.memory);

  final MemoryStore memory;
  final transport = FakeTransport();

  /// Which computer letters answer through the forward.
  final reachable = <String>{'a', 'b'};

  /// The status the computer returns for each token.
  final Map<String, int> tokenStatus = {};

  /// The host name the computer reports for each token.
  final Map<String, String> hosts = {};
  String? nextScan;

  /// Without permission no stream starts, and the kept replies still work.
  final notices = FakeNotices()..permitted = false;
  BrowserPage? console;
  String _lastTicket = '';

  Widget app() => MaterialApp(
    home: HomePage(
      transport: transport,
      store: memory,
      probe: (_) async => reachable.contains(_lastTicket[8]),
      checkToken: (_, token) async =>
          TokenCheck(tokenStatus[token] ?? 200, host: hosts[token]),
      scanner: (_) async => nextScan,
      notices: notices,
      console: (page) {
        console = page;
        return Scaffold(
          body: Builder(
            builder: (context) => Column(
              children: [
                const Text('console open'),
                for (final action in ['scan', 'disconnect', 'reconnect'])
                  TextButton(
                    onPressed: () => Navigator.of(context).pop(action),
                    child: Text('console $action'),
                  ),
                for (final target in page.saved)
                  TextButton(
                    onPressed: () =>
                        Navigator.of(context).pop('switch:${target.endpoint}'),
                    child: Text('console switch ${target.label}'),
                  ),
              ],
            ),
          ),
        );
      },
    ),
  );

  Future<void> start(WidgetTester tester) async {
    transport.onStart = (ticket) => _lastTicket = ticket;
    await tester.pumpWidget(app());
    await tester.pumpAndSettle();
  }

  Future<Connections> saved() =>
      ConnectionStore(memory, endpointOf: fakeEndpoint).load();
}

String link(String letter, {String code = '', int expires = 0}) {
  final parameters = {'v': '3', 'ticket': ticketFor(letter), 'port': '8788'};
  if (code.isNotEmpty) parameters['code'] = code;
  if (expires > 0) parameters['expires'] = '$expires';
  return Uri(
    scheme: 'remote-come-troll',
    host: 'pair',
    queryParameters: parameters,
  ).toString();
}

Future<void> savedA(MemoryStore memory) async {
  final store = ConnectionStore(memory, endpointOf: fakeEndpoint);
  await store.commit(
    const Connections(),
    SavedConnection(
      endpoint: endpointFor('a'),
      pairing: Pairing(ticket: ticketFor('a'), port: 8788),
      token: 'token-a',
    ),
  );
}

void main() {
  Future<Harness> openA(WidgetTester tester, MemoryStore memory) async {
    await savedA(memory);
    final harness = Harness(memory);
    await harness.start(tester);
    expect(find.text('console open'), findsOneWidget);
    return harness;
  }

  Future<void> scan(WidgetTester tester, Harness harness, String raw) async {
    harness.nextScan = raw;
    await tester.tap(find.text('console scan'));
    await tester.pumpAndSettle();
  }

  testWidgets(
    'a failed pairing with computer B keeps A, also after a restart',
    (tester) async {
      final memory = MemoryStore();
      final harness = await openA(tester, memory);
      final before = memory.values[ConnectionStore.key];
      harness.reachable.remove('b');
      await scan(tester, harness, link('b', code: 'c' * 32, expires: 0));

      expect(find.text('Could not pair with this computer.'), findsOneWidget);
      expect(find.textContaining('is unchanged.'), findsOneWidget);
      expect(memory.values[ConnectionStore.key], before);

      // The app restarts: a new HomePage over the same storage opens A.
      await tester.pumpWidget(const SizedBox());
      final restarted = Harness(memory);
      await restarted.start(tester);
      expect(find.text('console open'), findsOneWidget);
      expect(restarted.transport.started.last, ticketFor('a'));
      expect(await restarted.console!.token(), 'token-a');
    },
  );

  testWidgets('one action returns to the kept computer', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    harness.reachable.remove('b');
    await scan(tester, harness, link('b', code: 'c' * 32));
    await tester.tap(find.text('Return to computer aaaaaaaa'));
    await tester.pumpAndSettle();
    expect(find.text('console open'), findsOneWidget);
    expect(harness.transport.started.last, ticketFor('a'));
  });

  testWidgets('an expired code never starts the pipe', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    final starts = harness.transport.started.length;
    await scan(tester, harness, link('b', code: 'c' * 32, expires: 1000));
    expect(find.textContaining('This pairing code expired.'), findsOneWidget);
    expect(harness.transport.started.length, starts);
    expect((await harness.saved()).entries.keys, [endpointFor('a')]);
  });

  testWidgets('a token the computer refuses is not saved', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    harness.transport.issues['b'] = 'token-b';
    harness.tokenStatus['token-b'] = 401;
    await scan(tester, harness, link('b', code: 'c' * 32));
    expect(find.textContaining('The computer refused this phone.'), findsOne);
    final saved = await harness.saved();
    expect(saved.active, endpointFor('a'));
    expect(saved.entries.length, 1);
  });

  testWidgets('an interrupted enrollment saves nothing', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    // The forward answers, but no token arrives before the code is spent.
    await scan(tester, harness, link('b', code: 'c' * 32));
    expect(find.textContaining('did not issue a device token'), findsOne);
    final saved = await harness.saved();
    expect(saved.active, endpointFor('a'));
    expect(saved.entries.length, 1);
    expect(find.text('Return to computer aaaaaaaa'), findsOneWidget);
  });

  testWidgets('a successful re-pair replaces the token the console reads', (
    tester,
  ) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    final first = harness.console!;
    harness.transport.issues['a'] = 'token-a2';
    await scan(tester, harness, link('a', code: 'e' * 32, expires: 0));
    expect(find.text('console open'), findsOneWidget);
    final saved = await harness.saved();
    expect(saved.entries.length, 1);
    expect(saved.current!.token, 'token-a2');
    expect(memory.values[ConnectionStore.key], isNot(contains('e' * 32)));
    // A console opened before the re-pair still reads the new token.
    expect(await first.token(), 'token-a2');
  });

  testWidgets('switching between two saved computers', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    harness.transport.issues['b'] = 'token-b';
    await scan(tester, harness, link('b', code: 'c' * 32));
    expect(find.text('console open'), findsOneWidget);
    expect((await harness.saved()).active, endpointFor('b'));
    expect(await harness.console!.token(), 'token-b');

    await tester.tap(find.text('console switch computer aaaaaaaa'));
    await tester.pumpAndSettle();
    expect(find.text('console open'), findsOneWidget);
    expect(harness.transport.started.last, ticketFor('a'));
    expect((await harness.saved()).active, endpointFor('a'));
    expect(await harness.console!.token(), 'token-a');
    expect((await harness.saved()).entries.length, 2);
  });

  testWidgets('a failed switch removes the failed computer, not the working '
      'one', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    harness.transport.issues['b'] = 'token-b';
    await scan(tester, harness, link('b', code: 'c' * 32));
    expect((await harness.saved()).active, endpointFor('b'));

    harness.reachable.remove('a');
    await tester.tap(find.text('console switch computer aaaaaaaa'));
    await tester.pumpAndSettle();
    expect(find.text('Return to computer bbbbbbbb'), findsOneWidget);
    expect(find.text('Remove this computer'), findsNothing);

    await tester.tap(find.text('Remove computer aaaaaaaa'));
    await tester.pumpAndSettle();
    final saved = await harness.saved();
    expect(saved.entries.keys, [endpointFor('b')]);
    expect(saved.active, endpointFor('b'));
    // The phone goes back to the working computer, not to a dead end.
    expect(find.text('console open'), findsOneWidget);
    expect(harness.transport.started.last, ticketFor('b'));
  });

  testWidgets('a failed first pairing offers nothing to remove', (
    tester,
  ) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    final before = memory.values[ConnectionStore.key];
    harness.reachable.remove('b');
    await scan(tester, harness, link('b', code: 'c' * 32));
    expect(find.text('Could not pair with this computer.'), findsOneWidget);
    expect(find.textContaining('Remove '), findsNothing);
    expect(memory.values[ConnectionStore.key], before);
  });

  testWidgets('a saved computer that fails on launch can be removed', (
    tester,
  ) async {
    final memory = MemoryStore();
    await savedA(memory);
    final harness = Harness(memory)..reachable.remove('a');
    await harness.start(tester);
    expect(find.text('Retry'), findsOneWidget);
    await tester.tap(find.text('Remove computer aaaaaaaa'));
    await tester.pumpAndSettle();
    expect((await harness.saved()).entries, isEmpty);
  });

  testWidgets('a computer is named by the host it reports', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    harness.transport.issues['b'] = 'token-b';
    harness.hosts['token-b'] = 'Office-Mac.local';
    await scan(tester, harness, link('b', code: 'c' * 32));
    expect((await harness.saved()).current!.name, 'Office-Mac');

    await tester.tap(find.text('console switch computer aaaaaaaa'));
    await tester.pumpAndSettle();
    expect(find.text('console switch Office-Mac (bbbbbbbb)'), findsOneWidget);

    // The name survives a restart.
    await tester.pumpWidget(const SizedBox());
    final restarted = Harness(memory);
    await restarted.start(tester);
    expect(find.text('console switch Office-Mac (bbbbbbbb)'), findsOneWidget);
  });

  testWidgets('a removed computer takes its unsent replies with it', (
    tester,
  ) async {
    final harness = await openA(tester, MemoryStore());
    for (final letter in ['a', 'b']) {
      harness.notices.kept[endpointFor(letter)] = [
        UnsentReply(
          request: letter,
          target: const OpenTarget('run', 'Local'),
          title: 'Fix the lamp',
          text: 'private words',
        ),
      ];
    }
    await tester.tap(find.text('console disconnect'));
    await tester.pumpAndSettle();
    expect(harness.notices.kept.keys, [endpointFor('b')]);
  });

  /// Scan computer B, which reports the same name as the saved computer A. Rotate
  /// address does this: the same Mac, with a new endpoint id.
  Future<Harness> rotated(WidgetTester tester, MemoryStore memory) async {
    await savedA(memory);
    final harness = Harness(memory);
    harness.hosts['token-a'] = 'Office-Mac.local';
    await harness.start(tester);
    harness.transport.issues['b'] = 'token-b';
    harness.hosts['token-b'] = 'Office-Mac.local';
    harness.nextScan = link('b', code: 'c' * 32);
    await tester.tap(find.text('console scan'));
    // The spinner behind the question never settles.
    for (var i = 0; i < 10; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
    expect(find.text('Replace the old entry?'), findsOneWidget);
    expect(find.textContaining('Office-Mac (aaaaaaaa)'), findsOneWidget);
    return harness;
  }

  testWidgets('a rotated computer can replace its old entry', (tester) async {
    final harness = await rotated(tester, MemoryStore());
    await tester.tap(find.text('Replace'));
    await tester.pumpAndSettle();
    expect(find.text('console open'), findsOneWidget);
    final saved = await harness.saved();
    expect(saved.entries.keys, [endpointFor('b')]);
    expect(saved.active, endpointFor('b'));
    expect(harness.console!.saved, isEmpty);
  });

  testWidgets('two computers with one name can both stay', (tester) async {
    final harness = await rotated(tester, MemoryStore());
    await tester.tap(find.text('Keep both'));
    await tester.pumpAndSettle();
    expect(find.text('console open'), findsOneWidget);
    expect((await harness.saved()).entries.length, 2);

    // Only a new pairing asks. Opening a saved computer does not.
    await tester.tap(find.text('console switch Office-Mac (aaaaaaaa)'));
    await tester.pumpAndSettle();
    expect(find.text('Replace the old entry?'), findsNothing);
    expect(find.text('console open'), findsOneWidget);
  });

  testWidgets('an older install opens its migrated pairing', (tester) async {
    final memory = MemoryStore({
      ConnectionStore.legacyPairingKey:
          'remote-come-troll://pair?v=3&ticket=${ticketFor('a')}&port=8788',
      ConnectionStore.legacyTokenKey: DeviceToken.encode(
        ticketFor('a'),
        'token-a',
      ),
    });
    final harness = Harness(memory);
    await harness.start(tester);
    expect(find.text('console open'), findsOneWidget);
    expect(await harness.console!.token(), 'token-a');
  });

  testWidgets('a revoked phone is told to pair again, not offline', (
    tester,
  ) async {
    final memory = MemoryStore();
    await savedA(memory);
    final harness = Harness(memory);
    harness.reachable.remove('a');
    harness.transport.refused = 'device not enrolled';
    await harness.start(tester);
    expect(find.textContaining('The computer removed this phone.'), findsOne);
    expect(find.text('Could not reach the computer.'), findsNothing);
    expect(find.text('Remove computer aaaaaaaa'), findsOneWidget);
  });

  testWidgets('a refused code asks for a new pairing code', (tester) async {
    final memory = MemoryStore();
    final harness = await openA(tester, memory);
    harness.reachable.remove('b');
    harness.transport.refused = 'The pairing code is wrong or has expired.';
    await scan(tester, harness, link('b', code: 'c' * 32));
    expect(find.textContaining('was refused or has expired'), findsOne);
    expect((await harness.saved()).active, endpointFor('a'));
  });

  testWidgets(
    'an unconfirmed re-pair keeps both tokens and the next start uses the new one',
    (tester) async {
      final memory = MemoryStore();
      final harness = await openA(tester, memory);
      harness.transport.issues['a'] = 'token-a2';
      // The computer enrolled the new token, then the check timed out.
      harness.tokenStatus['token-a2'] = 0;
      await scan(tester, harness, link('a', code: 'e' * 32));
      expect(find.text('console open'), findsNothing);
      expect((await harness.saved()).current!.token, 'token-a');
      expect(memory.values[ConnectionStore.stagedKey], contains('token-a2'));

      // The app restarts. The computer now refuses the old token.
      await tester.pumpWidget(const SizedBox());
      final restarted = Harness(memory);
      restarted.tokenStatus['token-a'] = 401;
      await restarted.start(tester);
      expect(find.text('console open'), findsOneWidget);
      expect((await restarted.saved()).current!.token, 'token-a2');
      expect(memory.values.containsKey(ConnectionStore.stagedKey), isFalse);
      expect(await restarted.console!.token(), 'token-a2');
    },
  );

  testWidgets('a refused staged token falls back to the saved one', (
    tester,
  ) async {
    final memory = MemoryStore();
    await savedA(memory);
    await ConnectionStore(
      memory,
      endpointOf: fakeEndpoint,
    ).stage(endpointFor('a'), 'token-dead');
    final harness = Harness(memory);
    harness.tokenStatus['token-dead'] = 401;
    await harness.start(tester);
    expect(find.text('console open'), findsOneWidget);
    expect((await harness.saved()).current!.token, 'token-a');
    expect(memory.values.containsKey(ConnectionStore.stagedKey), isFalse);
  });
}
