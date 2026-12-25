import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/bridge_seal.dart';

void main() {
  test('a sealed page is the only one the app listens to', () {
    final seal = BridgeSeal();
    // An older page has no key.
    expect(seal.open('connection'), 'connection');
    expect(seal.open('seal:guess'), 'seal:guess');
    expect(seal.open('connection'), 'connection');

    expect(seal.open('seal:${seal.key}'), isNull);
    expect(seal.open('connection'), isNull);
    expect(seal.open('{"type":"auth-failed","status":401}'), isNull);
    expect(seal.open('guess:connection'), isNull);
    expect(seal.open('${seal.key}:connection'), 'connection');

    final old = seal.key;
    seal.renew();
    expect(seal.key, isNot(old));
    expect(seal.open('connection'), 'connection');
  });
}
