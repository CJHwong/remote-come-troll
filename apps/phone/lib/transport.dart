import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';

abstract class PipeTransport {
  Future<String> deviceKey();
  Future<void> start(String addr, int port);
  Future<void> stop();
  bool get running;
  String? get error;
}

class TransportError implements Exception {
  TransportError(this.message);

  final String message;

  @override
  String toString() => message;
}

class TailcatTransport implements PipeTransport {
  static const MethodChannel _channel = MethodChannel(
    'remote_come_troll/tailcat',
  );

  bool _running = false;
  String? _error;

  @override
  bool get running => _running;

  @override
  String? get error => _error;

  @override
  Future<String> deviceKey() async {
    final key = await _channel.invokeMethod<String>('deviceKey');
    if (key == null || key.isEmpty) {
      throw TransportError('Could not get the device public key.');
    }
    return key;
  }

  @override
  Future<void> start(String addr, int port) async {
    await stop();
    _error = null;
    try {
      final started = await _channel.invokeMethod<bool>('start', {
        'addr': addr,
        'port': port,
      });
      if (started != true) {
        throw TransportError('tailcat did not start.');
      }
    } on PlatformException catch (error) {
      throw TransportError(error.message ?? 'tailcat did not start.');
    }
    _running = true;
    try {
      await _waitForPort(port);
    } catch (error) {
      await stop();
      _error = '$error';
      rethrow;
    }
  }

  Future<void> _waitForPort(int port) async {
    final deadline = DateTime.now().add(const Duration(seconds: 8));
    while (DateTime.now().isBefore(deadline)) {
      try {
        final socket = await Socket.connect(
          InternetAddress.loopbackIPv4,
          port,
          timeout: const Duration(seconds: 1),
        );
        socket.destroy();
        return;
      } on SocketException {
        await Future<void>.delayed(const Duration(milliseconds: 250));
      }
    }
    throw TransportError('The tailcat forward did not open port $port.');
  }

  @override
  Future<void> stop() async {
    _running = false;
    try {
      await _channel.invokeMethod<void>('stop');
    } on PlatformException {
      // The activity may already be gone; the process is gone with it.
    }
  }
}
