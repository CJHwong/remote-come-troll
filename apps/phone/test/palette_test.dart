import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/palette.dart';

void main() {
  test('the page names its background, and nothing else counts', () {
    String said(Object color) => '{"type":"background","color":$color}';
    expect(pageBackground(said('"rgb(23, 26, 22)"')), const Color(0xFF171A16));
    for (final other in [
      'connection',
      '[]',
      '{"type":"auth-ok"}',
      said('7'),
      said('"red"'),
      said('"rgba(0, 0, 0, 0)"'),
      said('"rgb(300, 0, 0)"'),
    ]) {
      expect(pageBackground(other), isNull, reason: other);
    }
  });

  test('the icons stand out from the background', () {
    expect(
      barsOn(const Color(0xFF171A16)).statusBarIconBrightness,
      Brightness.light,
    );
    expect(barsOn(ground).statusBarIconBrightness, Brightness.dark);
  });
}
