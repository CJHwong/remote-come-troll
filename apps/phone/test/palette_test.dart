import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/main.dart';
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
    expect(
      barsOn(Palette.light.ground).statusBarIconBrightness,
      Brightness.dark,
    );
  });

  test('the colours are the ones of the console page', () {
    final css = File(
      '../../crates/server/web/assets/style.css',
    ).readAsStringSync();
    final split = css.indexOf('@media (prefers-color-scheme: dark)');
    for (final (palette, sheet) in [
      (Palette.light, css.substring(0, split)),
      (Palette.dark, css.substring(split)),
    ]) {
      for (final (name, color) in [
        ('bg', palette.ground),
        ('surface', palette.surface),
        ('ink', palette.ink),
        ('muted', palette.ink2),
        ('line', palette.line),
        ('accent', palette.green),
        ('accent-ink', palette.onGreen),
        ('warn', palette.amber),
      ]) {
        final hex = RegExp('--$name: #([0-9a-f]{6});').firstMatch(sheet)![1]!;
        expect(
          color,
          Color(int.parse('ff$hex', radix: 16)),
          reason: '${palette.brightness} --$name',
        );
      }
    }
  });

  testWidgets('the screens follow the phone between light and dark', (
    tester,
  ) async {
    final platform = tester.platformDispatcher;
    addTearDown(platform.clearPlatformBrightnessTestValue);
    for (final palette in [Palette.light, Palette.dark]) {
      platform.platformBrightnessTestValue = palette.brightness;
      await tester.pumpWidget(const RemoteComeTrollApp());
      await tester.pump(const Duration(seconds: 1));
      final screen = tester.element(find.byType(Scaffold).first);
      expect(Theme.of(screen).scaffoldBackgroundColor, palette.ground);
      final bars = tester.widget<AnnotatedRegion<SystemUiOverlayStyle>>(
        find.byType(AnnotatedRegion<SystemUiOverlayStyle>).first,
      );
      expect(bars.value, barsOn(palette.ground));
    }
  });
}
