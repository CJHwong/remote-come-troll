import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/pairing.dart';

void main() {
  test('parses a pairing code', () {
    final pairing = Pairing.parse(
      'remote-come-troll://pair?v=1&addr=nodekey:abcdef1234567890&port=8787',
    );
    expect(pairing, isNotNull);
    expect(pairing!.addr, 'nodekey:abcdef1234567890');
    expect(pairing.port, 8787);
    expect(Pairing.parse(pairing.toUri()), isNotNull);
  });

  test('parses a dumbpipe ticket code', () {
    final ticket = 'endpoint${'a' * 53}';
    final pairing = Pairing.parse(
      'remote-come-troll://pair?v=3&ticket=$ticket&port=8787',
    );
    expect(pairing, isNotNull);
    expect(pairing!.dumbpipe, isTrue);
    expect(pairing.ticket, ticket);
    expect(Pairing.parse(pairing.toUri())?.ticket, ticket);
    expect(
      Pairing.parse('remote-come-troll://pair?v=3&ticket=short&port=8787'),
      isNull,
    );
  });

  test('rejects another scheme and a bad port', () {
    expect(
      Pairing.parse('openimagine://pair?v=1&ticket=x&port=8787'),
      isNull,
    );
    expect(
      Pairing.parse(
        'remote-come-troll://pair?v=1&addr=nodekey:abcdef1234567890&port=0',
      ),
      isNull,
    );
  });
}
