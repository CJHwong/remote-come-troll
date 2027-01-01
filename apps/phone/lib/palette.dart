import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

/// The colours of the app's own screens. They are the ones of the console page, from
/// `--bg` to `--warn` in its style sheet, so the two look like one app.
class Palette {
  const Palette._({
    required this.brightness,
    required this.ground,
    required this.surface,
    required this.ink,
    required this.ink2,
    required this.line,
    required this.green,
    required this.onGreen,
    required this.amber,
  });

  static const light = Palette._(
    brightness: Brightness.light,
    ground: Color(0xFFECEDE5),
    surface: Color(0xFFFAFAF6),
    ink: Color(0xFF1B2119),
    ink2: Color(0xFF485044),
    line: Color(0xFFC9CFBF),
    green: Color(0xFF2D5A34),
    onGreen: Color(0xFFFFFFFF),
    amber: Color(0xFF7A4300),
  );

  static const dark = Palette._(
    brightness: Brightness.dark,
    ground: Color(0xFF171A16),
    surface: Color(0xFF20241E),
    ink: Color(0xFFECEEE7),
    ink2: Color(0xFFB0B7A9),
    line: Color(0xFF343A30),
    green: Color(0xFFA9CF93),
    onGreen: Color(0xFF18230F),
    amber: Color(0xFFF0C05A),
  );

  static Palette of(BuildContext context) =>
      Theme.of(context).brightness == Brightness.dark ? dark : light;

  final Brightness brightness;
  final Color ground;
  final Color surface;
  final Color ink;
  final Color ink2;
  final Color line;
  final Color green;
  final Color onGreen;
  final Color amber;
}

/// The system bars show the colour behind them, with icons that stand out from it.
SystemUiOverlayStyle barsOn(Color color) {
  final icons = color.computeLuminance() < 0.4
      ? Brightness.light
      : Brightness.dark;
  return SystemUiOverlayStyle(
    statusBarColor: Colors.transparent,
    systemNavigationBarColor: Colors.transparent,
    statusBarIconBrightness: icons,
    systemNavigationBarIconBrightness: icons,
  );
}

final _rgb = RegExp(r'^rgb\((\d{1,3}), (\d{1,3}), (\d{1,3})\)$');

/// The background that the console page reports, or null for any other message.
Color? pageBackground(String message) {
  final Object? decoded;
  try {
    decoded = jsonDecode(message);
  } on FormatException {
    return null;
  }
  if (decoded is! Map || decoded['type'] != 'background') return null;
  final color = decoded['color'];
  final parts = color is String ? _rgb.firstMatch(color) : null;
  if (parts == null) return null;
  final [red, green, blue] = [for (var i = 1; i < 4; i++) int.parse(parts[i]!)];
  if (red > 255 || green > 255 || blue > 255) return null;
  return Color.fromARGB(255, red, green, blue);
}

ThemeData buildTheme(Palette palette) {
  return ThemeData(
    useMaterial3: true,
    splashFactory: NoSplash.splashFactory,
    splashColor: Colors.transparent,
    highlightColor: Colors.transparent,
    hoverColor: Colors.transparent,
    scaffoldBackgroundColor: palette.ground,
    colorScheme:
        ColorScheme.fromSeed(
          seedColor: palette.green,
          brightness: palette.brightness,
        ).copyWith(
          primary: palette.green,
          onPrimary: palette.onGreen,
          surface: palette.surface,
          onSurface: palette.ink,
        ),
    textTheme: TextTheme(
      headlineMedium: TextStyle(
        fontFamily: 'serif',
        fontSize: 34,
        height: 1.1,
        color: palette.ink,
      ),
      bodyLarge: TextStyle(fontSize: 15, height: 1.5, color: palette.ink),
      bodySmall: TextStyle(fontSize: 12, height: 1.5, color: palette.ink2),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        backgroundColor: palette.green,
        foregroundColor: palette.onGreen,
        overlayColor: Colors.transparent,
        minimumSize: const Size.fromHeight(48),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
        textStyle: const TextStyle(fontSize: 15, fontWeight: FontWeight.w500),
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        foregroundColor: palette.green,
        overlayColor: Colors.transparent,
        side: BorderSide(color: palette.line),
        minimumSize: const Size.fromHeight(48),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        foregroundColor: palette.ink2,
        overlayColor: Colors.transparent,
      ),
    ),
  );
}
