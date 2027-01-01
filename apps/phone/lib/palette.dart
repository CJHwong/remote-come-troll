import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

const ground = Color(0xFFECEDE5);
const surface = Color(0xFFFAFAF6);
const ink = Color(0xFF1B2119);
const ink2 = Color(0xFF485044);
const line = Color(0xFFC9CFBF);
const green = Color(0xFF2D5A34);
const amber = Color(0xFF7A4300);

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

ThemeData buildTheme() {
  return ThemeData(
    useMaterial3: true,
    splashFactory: NoSplash.splashFactory,
    splashColor: Colors.transparent,
    highlightColor: Colors.transparent,
    hoverColor: Colors.transparent,
    scaffoldBackgroundColor: ground,
    colorScheme:
        ColorScheme.fromSeed(
          seedColor: green,
          brightness: Brightness.light,
        ).copyWith(
          primary: green,
          onPrimary: Colors.white,
          surface: surface,
          onSurface: ink,
        ),
    textTheme: const TextTheme(
      headlineMedium: TextStyle(
        fontFamily: 'serif',
        fontSize: 34,
        height: 1.1,
        color: ink,
      ),
      bodyLarge: TextStyle(fontSize: 15, height: 1.5, color: ink),
      bodySmall: TextStyle(fontSize: 12, height: 1.5, color: ink2),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        backgroundColor: green,
        foregroundColor: Colors.white,
        overlayColor: Colors.transparent,
        minimumSize: const Size.fromHeight(48),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
        textStyle: const TextStyle(fontSize: 15, fontWeight: FontWeight.w500),
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        foregroundColor: green,
        overlayColor: Colors.transparent,
        side: const BorderSide(color: line),
        minimumSize: const Size.fromHeight(48),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        foregroundColor: ink2,
        overlayColor: Colors.transparent,
      ),
    ),
  );
}
