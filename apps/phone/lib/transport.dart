import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:math';

import 'package:ffi/ffi.dart';
import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'l10n.dart';

abstract class PipeTransport {
  Future<void> start(String ticket, int port, {String? token, String? code});
  Future<void> stop();
  bool get running;
  String? get error;

  /// The device token issued on enrollment, or null before the first accepted
  /// connection. The caller stores it in secure storage.
  Future<String?> enrolledToken();

  /// The endpoint id a ticket names, as 64 hexadecimal characters, or null
  /// when the ticket does not parse. Saved credentials are keyed by it.
  Future<String?> endpointId(String ticket);

  /// The computer's last refusal of this phone, or null when there is none.
  Future<String?> refusal();
}

class TransportError implements Exception {
  TransportError(this.message);

  final String message;

  @override
  String toString() => message;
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
  _Token? _token;
  _Endpoint? _endpoint;
  _Token? _refusal;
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
    _token = library.lookupFunction<_TokenNative, _Token>('rct_pipe_token');
    try {
      _endpoint = library.lookupFunction<_EndpointNative, _Endpoint>(
        'rct_ticket_endpoint',
      );
    } on ArgumentError {
      // An older library lacks the symbol. endpointId reports it, so the
      // saved pairing stays untouched instead of being dropped.
      _endpoint = null;
    }
    try {
      _refusal = library.lookupFunction<_TokenNative, _Token>(
        'rct_pipe_refusal',
      );
    } on ArgumentError {
      // An older library cannot report a refusal. The phone then shows the
      // plain offline state, as before.
      _refusal = null;
    }
  }

  @override
  Future<String?> refusal() async {
    await _load();
    final read = _refusal;
    if (read == null) return null;
    const length = 512;
    final output = malloc<Uint8>(length);
    try {
      final count = read(output, length);
      if (count <= 0) return null;
      return utf8.decode(output.asTypedList(count), allowMalformed: true);
    } finally {
      malloc.free(output);
    }
  }

  @override
  Future<String?> endpointId(String ticketText) async {
    await _load();
    final endpoint = _endpoint;
    if (endpoint == null) {
      throw TransportError(
        L10n.t('The pipe library is too old to read a ticket. Update the app.'),
      );
    }
    final ticket = ticketText.toNativeUtf8();
    final output = malloc<Uint8>(64);
    try {
      if (endpoint(ticket, output, 64) != 0) return null;
      return String.fromCharCodes(output.asTypedList(64));
    } finally {
      malloc.free(output);
      malloc.free(ticket);
    }
  }

  @override
  Future<String?> enrolledToken() async {
    await _load();
    final output = malloc<Uint8>(64);
    try {
      if (_token!(output, 64) != 0) return null;
      return String.fromCharCodes(output.asTypedList(64));
    } finally {
      malloc.free(output);
    }
  }

  Future<String> deviceKey() async {
    await _load();
    final identity = await _identity();
    final secret = identity.toNativeUtf8();
    final output = malloc<Uint8>(64);
    try {
      if (_deviceKey!(secret, output) != 0) {
        throw TransportError(L10n.t('Could not derive the device public key.'));
      }
      return String.fromCharCodes(output.asTypedList(64));
    } finally {
      malloc.free(output);
      malloc.free(secret);
    }
  }

  @override
  Future<void> start(
    String ticketText,
    int port, {
    String? token,
    String? code,
  }) async {
    final generation = ++_generation;
    _stopCurrent();
    _error = null;
    await _load();
    if (generation != _generation) return;
    final identity = await _identity();
    if (generation != _generation) return;
    final ticket = ticketText.toNativeUtf8();
    final secret = identity.toNativeUtf8();
    final tokenPointer = token == null ? nullptr : token.toNativeUtf8();
    final codePointer = code == null ? nullptr : code.toNativeUtf8();
    try {
      final result = _start!(ticket, port, secret, tokenPointer, codePointer);
      if (result != 0) {
        throw TransportError(
          L10n.t('The pipe refused the ticket (code {code}).', {
            'code': '$result',
          }),
        );
      }
    } finally {
      malloc.free(ticket);
      malloc.free(secret);
      if (token != null) malloc.free(tokenPointer);
      if (code != null) malloc.free(codePointer);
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
    throw TransportError(
      L10n.t('The computer did not answer through the ticket.'),
    );
  }
}

typedef _StartNative =
    Int32 Function(
      Pointer<Utf8>,
      Uint16,
      Pointer<Utf8>,
      Pointer<Utf8>,
      Pointer<Utf8>,
    );
typedef _Start =
    int Function(
      Pointer<Utf8>,
      int,
      Pointer<Utf8>,
      Pointer<Utf8>,
      Pointer<Utf8>,
    );
typedef _StopNative = Void Function();
typedef _Stop = void Function();
typedef _DeviceKeyNative = Int32 Function(Pointer<Utf8>, Pointer<Uint8>);
typedef _DeviceKey = int Function(Pointer<Utf8>, Pointer<Uint8>);
typedef _TokenNative = Int32 Function(Pointer<Uint8>, IntPtr);
typedef _Token = int Function(Pointer<Uint8>, int);
typedef _EndpointNative = Int32 Function(Pointer<Utf8>, Pointer<Uint8>, IntPtr);
typedef _Endpoint = int Function(Pointer<Utf8>, Pointer<Uint8>, int);
