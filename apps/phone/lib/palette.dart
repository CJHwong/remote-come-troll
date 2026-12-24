import 'package:flutter/material.dart';

const ground = Color(0xFFECEDE5);
const surface = Color(0xFFFAFAF6);
const ink = Color(0xFF1B2119);
const ink2 = Color(0xFF485044);
const line = Color(0xFFC9CFBF);
const green = Color(0xFF2D5A34);
const amber = Color(0xFF7A4300);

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
