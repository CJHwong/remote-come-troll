import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/pairing.dart';

void main() {
  const ticketA = 'endpointaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
  const ticketB = 'endpointbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

  test('a token is returned for the ticket that issued it', () {
    final stored = DeviceToken.encode(ticketA, 'token-a');
    expect(DeviceToken.forTicket(stored, ticketA), 'token-a');
  });

  test('a token for one computer is never returned for another', () {
    final stored = DeviceToken.encode(ticketA, 'token-a');
    expect(DeviceToken.forTicket(stored, ticketB), isNull);
  });

  test('a legacy unbound token is ignored, so the server mints a new one', () {
    expect(DeviceToken.forTicket('token-a', ticketA), isNull);
  });

  test('missing, empty and malformed records yield no token', () {
    expect(DeviceToken.forTicket(null, ticketA), isNull);
    expect(DeviceToken.forTicket('', ticketA), isNull);
    expect(DeviceToken.forTicket('[1,2]', ticketA), isNull);
    expect(DeviceToken.forTicket('{"ticket":"$ticketA"}', ticketA), isNull);
    expect(
      DeviceToken.forTicket('{"ticket":"$ticketA","token":""}', ticketA),
      isNull,
    );
  });

  test('a pairing that is saved without its code keeps its ticket', () {
    final pairing = Pairing.parse(
      'remote-come-troll://pair?v=3&ticket=$ticketA&port=8788&code=${'a' * 32}',
    );
    expect(pairing, isNotNull);
    final saved = Pairing.parse(pairing!.toStoredUri());
    expect(saved!.ticket, ticketA);
    expect(saved.code, isEmpty);
  });
}
