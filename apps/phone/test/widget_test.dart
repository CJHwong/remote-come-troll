import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/pairing.dart';

void main() {
  test('parses a dumbpipe ticket code', () {
    final ticket = 'endpoint${'a' * 53}';
    final pairing = Pairing.parse(
      'remote-come-troll://pair?v=3&ticket=$ticket&port=8787',
    );
    expect(pairing, isNotNull);
    expect(pairing!.ticket, ticket);
    expect(pairing.port, 8787);
    expect(Pairing.parse(pairing.toUri())?.ticket, ticket);
    expect(
      Pairing.parse('remote-come-troll://pair?v=3&ticket=short&port=8787'),
      isNull,
    );
  });

  test('keeps a single-use code out of the saved pairing', () {
    final ticket = 'endpoint${'a' * 53}';
    final code = 'b' * 32;
    final pairing = Pairing.parse(
      'remote-come-troll://pair?v=3&ticket=$ticket&port=8787&code=$code&expires=1234',
    );
    expect(pairing, isNotNull);
    expect(pairing!.code, code);
    expect(pairing.expires, 1234);
    final stored = Pairing.parse(pairing.toStoredUri());
    expect(stored, isNotNull);
    expect(stored!.code, isEmpty);
    expect(stored.toUri(), isNot(contains('code=')));
  });

  test('rejects a malformed enrollment code', () {
    final ticket = 'endpoint${'a' * 53}';
    expect(
      Pairing.parse(
        'remote-come-troll://pair?v=3&ticket=$ticket&port=8787&code=short',
      ),
      isNull,
    );
  });

  test('rejects a tailcat code', () {
    expect(
      Pairing.parse(
        'remote-come-troll://pair?v=1&addr=nodekey:abcdef1234567890&port=8787',
      ),
      isNull,
    );
  });

  test('rejects another scheme and a bad port', () {
    final ticket = 'endpoint${'a' * 53}';
    expect(
      Pairing.parse('openimagine://pair?v=3&ticket=$ticket&port=8787'),
      isNull,
    );
    expect(
      Pairing.parse('remote-come-troll://pair?v=3&ticket=$ticket&port=0'),
      isNull,
    );
  });
}
