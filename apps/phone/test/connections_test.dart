import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/connections.dart';
import 'package:remote_come_troll_phone/pairing.dart';

import 'support.dart';

void main() {
  ConnectionStore storeOver(MemoryStore memory) =>
      ConnectionStore(memory, endpointOf: fakeEndpoint);

  SavedConnection entry(String letter, String token, {String variant = ''}) =>
      SavedConnection(
        endpoint: endpointFor(letter),
        pairing: Pairing(
          ticket: ticketFor(letter, variant: variant),
          port: 8788,
        ),
        token: token,
      );

  test('a commit writes the link and the token in one write', () async {
    final memory = MemoryStore();
    final store = storeOver(memory);
    final saved = await store.commit(await store.load(), entry('a', 'token-a'));
    expect(memory.writes, 1);
    expect(memory.values.keys, [ConnectionStore.key]);
    expect(saved.current!.token, 'token-a');
    final restarted = await storeOver(memory).load();
    expect(restarted.active, endpointFor('a'));
    expect(restarted.current!.pairing.ticket, ticketFor('a'));
  });

  test('the saved link never keeps a pairing code', () async {
    final memory = MemoryStore();
    final store = storeOver(memory);
    final scanned = Pairing(
      ticket: ticketFor('a'),
      port: 8788,
      code: 'c' * 32,
      expires: 1,
    );
    await store.commit(
      const Connections(),
      SavedConnection(endpoint: endpointFor('a'), pairing: scanned, token: 't'),
    );
    expect(memory.values[ConnectionStore.key], isNot(contains('c' * 32)));
  });

  test('a token is keyed by endpoint id, not by ticket text', () async {
    final memory = MemoryStore();
    final store = storeOver(memory);
    var saved = await store.commit(const Connections(), entry('a', 'old'));
    saved = await store.commit(saved, entry('a', 'new', variant: 'relay2'));
    expect(saved.entries.length, 1);
    expect(saved.current!.token, 'new');
    expect(saved.current!.pairing.ticket, ticketFor('a', variant: 'relay2'));
  });

  test('removing the active computer keeps the others', () async {
    final store = storeOver(MemoryStore());
    var saved = await store.commit(const Connections(), entry('a', 'ta'));
    saved = await store.commit(saved, entry('b', 'tb'));
    saved = await store.remove(saved, endpointFor('b'));
    expect(saved.active, isNull);
    expect(saved.entries.keys, [endpointFor('a')]);
  });

  test('a host name is cleaned before it becomes a label', () {
    expect(hostLabel('Office-Mac.local'), 'Office-Mac');
    expect(hostLabel('  build-box  '), 'build-box');
    expect(hostLabel(''), isNull);
    expect(hostLabel(null), isNull);
    expect(hostLabel('bad\nname'), isNull);
    expect(hostLabel('x' * 65), isNull);
  });

  test('a saved name survives a restart, and an old record has none', () async {
    final memory = MemoryStore();
    final store = storeOver(memory);
    final named = SavedConnection(
      endpoint: endpointFor('b'),
      pairing: Pairing(ticket: ticketFor('b'), port: 8788),
      token: 'token-b',
      name: 'Office-Mac',
    );
    var saved = await store.commit(await store.load(), entry('a', 'token-a'));
    saved = await store.commit(saved, named);
    final restarted = await storeOver(memory).load();
    expect(restarted.entries[endpointFor('b')]!.label, 'Office-Mac (bbbbbbbb)');
    expect(restarted.entries[endpointFor('a')]!.label, 'computer aaaaaaaa');
  });

  test('an older install migrates its working pairing', () async {
    final memory = MemoryStore({
      ConnectionStore.legacyPairingKey:
          'remote-come-troll://pair?v=3&ticket=${ticketFor('a')}&port=8790',
      ConnectionStore.legacyTokenKey: DeviceToken.encode(
        ticketFor('a'),
        'token-a',
      ),
    });
    final migrated = await storeOver(memory).load();
    expect(migrated.current!.token, 'token-a');
    expect(migrated.current!.pairing.port, 8790);
    expect(memory.values.keys, [ConnectionStore.key]);
  });

  test(
    'migration keeps the computer with a token, not a failed newer scan',
    () async {
      // An older app saved the new link, with its code, before the scan
      // worked. The token still belongs to computer A.
      final memory = MemoryStore({
        ConnectionStore.legacyPairingKey:
            'remote-come-troll://pair?v=3&ticket=${ticketFor('b')}&port=8788&code=${'d' * 32}',
        ConnectionStore.legacyTokenKey: DeviceToken.encode(
          ticketFor('a'),
          'token-a',
        ),
      });
      final migrated = await storeOver(memory).load();
      expect(migrated.active, endpointFor('a'));
      expect(migrated.entries.length, 1);
      expect(migrated.current!.token, 'token-a');
    },
  );

  test('a failed migration keeps the old keys', () async {
    final legacy = {
      ConnectionStore.legacyPairingKey:
          'remote-come-troll://pair?v=3&ticket=${ticketFor('a')}&port=8788',
      ConnectionStore.legacyTokenKey: DeviceToken.encode(ticketFor('a'), 't'),
    };
    final memory = MemoryStore({...legacy});
    final store = ConnectionStore(
      memory,
      endpointOf: (_) async => throw StateError('old library'),
    );
    await expectLater(store.load(), throwsStateError);
    expect(memory.values, legacy);
  });
}
