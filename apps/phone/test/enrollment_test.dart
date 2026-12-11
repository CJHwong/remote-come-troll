import 'package:flutter/material.dart';
import 'package:mobile_scanner/mobile_scanner.dart';
import 'package:remote_come_troll_phone/scanner.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/enrollment.dart';
import 'package:remote_come_troll_phone/pairing.dart';

void main() {
  const host = '192.168.1.2';
  final pin = 'ab' * 32;
  final token = 'Ab_9' * 10;
  String invite({String ip = host, String version = '2'}) =>
      'remote-come-troll://pair?v=$version&host=$ip&port=18885&token=$token&pin=$pin';

  test('enrollment accepts only a pinned local invitation for this app', () {
    final valid = EnrollmentInvitation.parse(invite());
    expect(valid?.host, host);
    expect(valid?.port, 18885);
    for (final ip in [
      '127.0.0.1',
      '8.8.8.8',
      'example.com',
      '172.32.0.1',
      '::1',
    ]) {
      expect(EnrollmentInvitation.parse(invite(ip: ip)), isNull);
    }
    expect(EnrollmentInvitation.parse(invite(ip: '172.31.255.1')), isNotNull);
    expect(EnrollmentInvitation.parse(invite(version: '1')), isNull);
    expect(
      EnrollmentInvitation.parse(invite().replaceFirst(pin, 'missing')),
      isNull,
    );
    expect(
      EnrollmentInvitation.parse(
        invite().replaceFirst('remote-come-troll:', 'other:'),
      ),
      isNull,
    );
    expect(EnrollmentInvitation.parse('${invite()}&port=123'), isNull);
  });
  test('malformed UTF-8 in a scanned or pasted code is refused', () {
    const malformed = 'remote-come-troll://pair?v=2&token=%FF';
    expect(EnrollmentInvitation.parse(malformed), isNull);
    expect(Pairing.parse(malformed), isNull);
  });

  testWidgets(
    'the scanner passes a v2 invite to the same pairing flow as manual entry',
    (tester) async {
      String? scanned;
      await tester.pumpWidget(
        MaterialApp(
          home: Builder(
            builder: (context) => TextButton(
              onPressed: () async {
                scanned = await Navigator.of(context).push<String>(
                  MaterialPageRoute(builder: (_) => const ScannerPage()),
                );
              },
              child: const Text('Scan'),
            ),
          ),
        ),
      );
      await tester.tap(find.text('Scan'));
      await tester.pumpAndSettle();
      final scanner = tester.widget<MobileScanner>(find.byType(MobileScanner));
      scanner.onDetect!(
        BarcodeCapture(barcodes: [Barcode(rawValue: invite())]),
      );
      await tester.pumpAndSettle();
      expect(scanned, invite());
    },
  );
}
