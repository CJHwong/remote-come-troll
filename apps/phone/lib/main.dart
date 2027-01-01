import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_localizations/flutter_localizations.dart';

import 'home.dart';
import 'l10n.dart';
import 'palette.dart';
import 'screen_awake.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  L10n.configure(WidgetsBinding.instance.platformDispatcher.locale);
  SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
  runApp(const ScreenAwake(child: RemoteComeTrollApp()));
}

class RemoteComeTrollApp extends StatelessWidget {
  const RemoteComeTrollApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: L10n.t('Remote Come Troll'),
      debugShowCheckedModeBanner: false,
      theme: buildTheme(Palette.light),
      darkTheme: buildTheme(Palette.dark),
      locale: L10n.locale,
      supportedLocales: const [Locale('en'), Locale('zh', 'TW')],
      localizationsDelegates: const [
        GlobalMaterialLocalizations.delegate,
        GlobalWidgetsLocalizations.delegate,
        GlobalCupertinoLocalizations.delegate,
      ],
      // The console page sets its own style, and every other screen has this ground.
      builder: (context, child) => AnnotatedRegion(
        value: barsOn(Palette.of(context).ground),
        child: child ?? const SizedBox.shrink(),
      ),
      home: const HomePage(),
    );
  }
}
