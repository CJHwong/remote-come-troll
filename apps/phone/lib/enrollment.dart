import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';

import 'pairing.dart';

class EnrollmentInvitation {
  const EnrollmentInvitation._(this.host, this.port, this._token, this._pin);

  final String host;
  final int port;
  final String _token;
  final String _pin;

  static EnrollmentInvitation? parse(String raw) {
    if (raw.length > 4096) return null;
    final uri = Uri.tryParse(raw.trim());
    if (uri == null ||
        uri.scheme != 'remote-come-troll' ||
        uri.authority != 'pair' ||
        uri.path.isNotEmpty ||
        uri.hasFragment) {
      return null;
    }
    try {
      final fields = uri.queryParametersAll;
      if (fields.values.any((values) => values.length != 1)) return null;
      final query = uri.queryParameters;
      if (query['v'] != '2') return null;
      final host = query['host'] ?? '';
      final ip = InternetAddress.tryParse(host);
      if (ip == null ||
          ip.type != InternetAddressType.IPv4 ||
          ip.address != host) {
        return null;
      }
      final bytes = ip.rawAddress;
      final local =
          bytes[0] == 10 ||
          (bytes[0] == 172 && bytes[1] >= 16 && bytes[1] <= 31) ||
          (bytes[0] == 192 && bytes[1] == 168) ||
          (bytes[0] == 169 && bytes[1] == 254);
      final port = int.tryParse(query['port'] ?? '');
      final token = query['token'] ?? '';
      final pin = query['pin'] ?? '';
      if (!local ||
          port == null ||
          port < 1 ||
          port > 65535 ||
          !RegExp(r'^[A-Za-z0-9_-]{32,256}$').hasMatch(token) ||
          !RegExp(r'^[0-9a-f]{64}$').hasMatch(pin)) {
        return null;
      }
      return EnrollmentInvitation._(host, port, token, pin);
    } on FormatException {
      return null;
    } on ArgumentError {
      return null;
    }
  }
}

class EnrollmentError implements Exception {
  const EnrollmentError(this.status);
  final int status;
}

class EnrollmentClient {
  EnrollmentClient(this.invitation);
  final EnrollmentInvitation invitation;
  HttpClient? _active;
  bool _closed = false;

  void close() {
    _closed = true;
    _active?.close(force: true);
  }

  Future<Map<String, dynamic>> _post(
    String path,
    Map<String, String> body,
  ) async {
    if (_closed) throw const EnrollmentError(0);
    final client = HttpClient(context: SecurityContext(withTrustedRoots: false))
      ..connectionTimeout = const Duration(seconds: 8)
      ..findProxy = (_) => 'DIRECT';
    _active = client;
    var verified = false;
    client.badCertificateCallback = (certificate, host, port) {
      verified =
          host == invitation.host &&
          port == invitation.port &&
          sha256.convert(certificate.der).toString() == invitation._pin;
      return verified;
    };
    Future<Map<String, dynamic>> send() async {
      final uri = Uri(
        scheme: 'https',
        host: invitation.host,
        port: invitation.port,
        path: path,
      );
      final request = await client.postUrl(uri);
      // A fresh client has no trusted roots or reused TLS sessions. Require a
      // verified leaf even if the platform accepts a certificate independently.
      if (!verified || _closed) throw const EnrollmentError(0);
      request.followRedirects = false;
      request.headers.contentType = ContentType.json;
      final encoded = utf8.encode(jsonEncode(body));
      request.contentLength = encoded.length;
      request.add(encoded);
      final response = await request.close();
      if (response.statusCode != 200) {
        throw EnrollmentError(response.statusCode);
      }
      final bytes = <int>[];
      await for (final chunk in response) {
        if (bytes.length + chunk.length > 8192) throw const FormatException();
        bytes.addAll(chunk);
      }
      final decoded = jsonDecode(utf8.decode(bytes));
      if (decoded is! Map<String, dynamic>) throw const FormatException();
      return decoded;
    }

    try {
      return await send().timeout(const Duration(seconds: 12));
    } finally {
      client.close(force: true);
      _active = null;
    }
  }

  Future<Pairing> enroll(
    String publicKey,
    void Function(String) waiting,
  ) async {
    final hex = publicKey.replaceFirst(RegExp(r'^nodekey:'), '');
    if (!RegExp(r'^[0-9a-fA-F]{64}$').hasMatch(hex)) {
      throw const FormatException();
    }
    final bytes = [
      for (var i = 0; i < hex.length; i += 2)
        int.parse(hex.substring(i, i + 2), radix: 16),
    ];
    final expectedFingerprint = sha256
        .convert(bytes)
        .toString()
        .substring(0, 12);
    final pending = await _post('/pair/request', {
      'token': invitation._token,
      'publicKey': hex.toLowerCase(),
      'label': 'Android phone',
    });
    final id = pending['requestId'],
        receipt = pending['receipt'],
        fingerprint = pending['fingerprint'];
    if (pending['state'] != 'pending' ||
        id is! String ||
        id.isEmpty ||
        receipt is! String ||
        receipt.isEmpty ||
        fingerprint != expectedFingerprint) {
      throw const FormatException();
    }
    waiting(expectedFingerprint);
    while (!_closed) {
      await Future<void>.delayed(const Duration(seconds: 1));
      final status = await _post('/pair/status', {
        'requestId': id,
        'receipt': receipt,
      });
      if (status['state'] == 'pending') continue;
      if (status['state'] == 'denied') throw const EnrollmentError(403);
      final uri = status['pairUri'];
      final pairing = uri is String ? Pairing.parse(uri) : null;
      if (status['state'] != 'approved' || pairing == null) {
        throw const FormatException();
      }
      return pairing;
    }
    throw const EnrollmentError(0);
  }
}
