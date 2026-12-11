import 'package:flutter/material.dart';

const cream = Color(0xFFF1F2ED);
const surface = Color(0xFFF8F8F4);
const ink = Color(0xFF141815);
const ink2 = Color(0xFF5D675F);
const line = Color(0xFFD8DDD4);
const green = Color(0xFF0D6B57);
const amber = Color(0xFF9B5A0C);

ThemeData buildTheme() {
  return ThemeData(
    useMaterial3: true,
    splashFactory: NoSplash.splashFactory,
    splashColor: Colors.transparent,
    highlightColor: Colors.transparent,
    hoverColor: Colors.transparent,
    scaffoldBackgroundColor: cream,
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
