import 'dart:async';
import 'dart:ffi';
import 'dart:io';
import 'dart:math';

import 'package:ffi/ffi.dart';
import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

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

/// The dumbpipe transport runs iroh inside this process. A standalone process
/// aborts on Android without the Java VM and application context, which
/// MainActivity passes to the native library at startup.
class DumbpipeTransport implements PipeTransport {
  static const MethodChannel _channel = MethodChannel(
    'remote_come_troll/native',
  );
  static const FlutterSecureStorage _storage = FlutterSecureStorage();
  static const _secretKey = 'endpoint_secret';

  _Start? _start;
  _Stop? _stop;
  _DeviceKey? _deviceKey;
  Future<String>? _identityInProgress;
  bool _running = false;
  int _generation = 0;
  String? _error;

  @override
  bool get running => _running;

  @override
  String? get error => _error;

  /// One identity per phone. A new one on each start would show the same
  /// device as a new one after every restart.
  Future<String> _identity() {
    return _identityInProgress ??= _loadIdentity().whenComplete(() {
      _identityInProgress = null;
    });
  }

  Future<String> _loadIdentity() async {
    final stored = await _storage.read(key: _secretKey);
    if (stored != null && RegExp(r'^[0-9a-f]{64}$').hasMatch(stored)) {
      return stored;
    }
    final random = Random.secure();
    final secret = List.generate(
      32,
      (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0'),
    ).join();
    await _storage.write(key: _secretKey, value: secret);
    return secret;
  }

  Future<void> _load() async {
    if (_deviceKey != null) return;
    final directory =
        await _channel.invokeMethod<String>('nativeLibraryDir') ?? '';
    final library = DynamicLibrary.open('$directory/librc_troll_pipe.so');
    _start = library.lookupFunction<_StartNative, _Start>('rct_pipe_start');
    _stop = library.lookupFunction<_StopNative, _Stop>('rct_pipe_stop');
    _deviceKey = library.lookupFunction<_DeviceKeyNative, _DeviceKey>(
      'rct_pipe_device_key',
    );
  }

  @override
  Future<String> deviceKey() async {
    await _load();
    final identity = await _identity();
    final secret = identity.toNativeUtf8();
    final output = malloc<Uint8>(64);
    try {
      if (_deviceKey!(secret, output) != 0) {
        throw TransportError('Could not derive the device public key.');
      }
      return String.fromCharCodes(output.asTypedList(64));
    } finally {
      malloc.free(output);
      malloc.free(secret);
    }
  }

  @override
  Future<void> start(String address, int port) async {
    final generation = ++_generation;
    _stopCurrent();
    _error = null;
    await _load();
    if (generation != _generation) return;
    final identity = await _identity();
    if (generation != _generation) return;
    final ticket = address.toNativeUtf8();
    final secret = identity.toNativeUtf8();
    try {
      final code = _start!(ticket, port, secret);
      if (code != 0) {
        throw TransportError('The pipe refused the ticket (code $code).');
      }
    } finally {
      malloc.free(ticket);
      malloc.free(secret);
    }
    _running = true;
    try {
      await _waitForPort(port, generation);
    } catch (error) {
      if (generation != _generation) return;
      _stopCurrent();
      _running = false;
      _error = '$error';
      rethrow;
    }
  }

  @override
  Future<void> stop() async {
    _generation++;
    _stopCurrent();
  }

  void _stopCurrent() {
    _stop?.call();
    _running = false;
  }

  Future<void> _waitForPort(int port, int generation) async {
    final deadline = DateTime.now().add(const Duration(seconds: 12));
    while (generation == _generation && DateTime.now().isBefore(deadline)) {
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
    if (generation != _generation) return;
    throw TransportError('The computer did not answer through the ticket.');
  }
}

typedef _StartNative = Int32 Function(Pointer<Utf8>, Uint16, Pointer<Utf8>);
typedef _Start = int Function(Pointer<Utf8>, int, Pointer<Utf8>);
typedef _StopNative = Void Function();
typedef _Stop = void Function();
typedef _DeviceKeyNative = Int32 Function(Pointer<Utf8>, Pointer<Uint8>);
typedef _DeviceKey = int Function(Pointer<Utf8>, Pointer<Uint8>);
