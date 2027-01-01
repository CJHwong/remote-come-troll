import 'dart:async';

import 'package:flutter/material.dart';

import 'probe.dart';

/// Monitors an already open console. Recovery restarts only the transport.
/// Each health answer goes to [onHealth], which owns the browser session.
class ConnectionRecovery extends StatefulWidget {
  const ConnectionRecovery({
    super.key,
    required this.probe,
    required this.restart,
    required this.reconnecting,
    required this.offline,
    required this.retry,
    required this.leave,
    this.onLeave,
    this.onHealth,
  });

  final Future<Health?> Function() probe;
  final Future<void> Function() restart;
  final String reconnecting, offline, retry, leave;
  final VoidCallback? onLeave;
  final Future<void> Function(Health?)? onHealth;

  @override
  State<ConnectionRecovery> createState() => _ConnectionRecoveryState();
}

class _ConnectionRecoveryState extends State<ConnectionRecovery>
    with WidgetsBindingObserver {
  static const _offlineAfter = 11;
  Timer? _timer;
  bool _checking = false;
  bool _active = false;
  int _generation = 0;
  int _misses = 0;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _active =
        WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed;
    if (_active) _schedule(const Duration(seconds: 15));
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final active = state == AppLifecycleState.resumed;
    if (_active == active) return;
    _active = active;
    _generation++;
    _timer?.cancel();
    if (active) _retry();
  }

  void _retry() {
    setState(() => _misses = 0);
    _schedule(Duration.zero);
  }

  void _schedule(Duration delay) {
    _timer?.cancel();
    _timer = Timer(delay, _check);
  }

  Future<void> _check() async {
    if (_checking || !_active) return;
    _checking = true;
    final generation = _generation;
    try {
      final health = await widget.probe();
      if (!mounted || generation != _generation) return;
      await widget.onHealth?.call(health);
      if (!mounted || generation != _generation) return;
      // An incompatible server answers, but a new forward cannot fix it.
      final online = health != null;
      final misses = online ? 0 : _misses + 1;
      if (_misses != misses) setState(() => _misses = misses);
      // Give a stalled radio time to recover before replacing the forward. A
      // replacement can fail too, so a long outage gets a new one now and then.
      if (misses % 4 == 3) {
        try {
          await widget.restart();
        } on Exception catch (error) {
          debugPrint(
            'Console transport restart failed (${error.runtimeType}).',
          );
        } on StateError catch (error) {
          debugPrint('Console transport unavailable (${error.runtimeType}).');
        }
      }
    } finally {
      _checking = false;
      if (mounted && _active) {
        _schedule(
          generation != _generation
              ? Duration.zero
              : Duration(
                  seconds: _misses == 0
                      ? 15
                      : _misses < 4
                      ? 4
                      : _misses < _offlineAfter
                      ? 8
                      // The computer may sleep for hours and then come back.
                      : 30,
                ),
        );
      }
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_misses < 2) return const SizedBox.shrink();
    final exhausted = _misses >= _offlineAfter;
    return Padding(
      padding: const EdgeInsets.only(top: 64),
      child: Align(
        alignment: Alignment.topCenter,
        child: Material(
          color: Theme.of(context).colorScheme.surfaceContainerHigh,
          borderRadius: BorderRadius.circular(12),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
            child: Wrap(
              alignment: WrapAlignment.center,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Semantics(
                  liveRegion: true,
                  child: Text(exhausted ? widget.offline : widget.reconnecting),
                ),
                if (exhausted)
                  TextButton(onPressed: _retry, child: Text(widget.retry)),
                if (exhausted)
                  TextButton(
                    onPressed:
                        widget.onLeave ?? () => Navigator.of(context).pop(true),
                    child: Text(widget.leave),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
