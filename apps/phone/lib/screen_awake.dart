import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

/// Keeps the screen on while a person uses the app, and lets it sleep after a few
/// minutes without a touch. Alerts stay quiet while the app is in front, so a phone
/// that never sleeps on a desk would never call.
class ScreenAwake extends StatefulWidget {
  const ScreenAwake({super.key, required this.child, this.keepOn = _native});

  final Widget child;
  final Future<void> Function(bool on) keepOn;

  static const rest = Duration(minutes: 5);

  static Future<void> _native(bool on) => const MethodChannel(
    'remote_come_troll/native',
  ).invokeMethod<void>('keepScreenOn', on);

  @override
  State<ScreenAwake> createState() => _ScreenAwakeState();
}

class _ScreenAwakeState extends State<ScreenAwake> with WidgetsBindingObserver {
  Timer? _timer;
  bool _on = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _touched();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) _touched();
  }

  void _touched() {
    _timer?.cancel();
    _timer = Timer(ScreenAwake.rest, () => _keep(false));
    _keep(true);
  }

  void _keep(bool on) {
    if (_on == on) return;
    _on = on;
    unawaited(_tell(on));
  }

  Future<void> _tell(bool on) async {
    try {
      await widget.keepOn(on);
    } on Exception catch (error) {
      // The screen then follows the phone's own setting, which is safe.
      debugPrint('Could not change the screen time (${error.runtimeType}).');
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) =>
      Listener(onPointerDown: (_) => _touched(), child: widget.child);
}
