import 'dart:convert';

/// A device token, bound to the ticket of the computer that issued it.
///
/// A token from one computer must never reach another computer's pipe. The
/// stored record names its ticket, and a record for any other ticket is ignored.
class DeviceToken {
  const DeviceToken._();

  static String encode(String ticket, String token) =>
      jsonEncode({'ticket': ticket, 'token': token});

  /// The token issued for [ticket], or null when the record names another
  /// computer, is malformed, or has no token.
  static String? forTicket(String? raw, String ticket) {
    if (raw == null || raw.isEmpty) return null;
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map) return null;
    final token = decoded['token'];
    if (decoded['ticket'] != ticket || token is! String || token.isEmpty) {
      return null;
    }
    return token;
  }
}

/// A saved way to reach the computer: a dumbpipe ticket and the loopback port.
class Pairing {
  const Pairing({
    required this.ticket,
    required this.port,
    this.code = '',
    this.expires = 0,
  });

  final String ticket;
  final int port;

  /// The studio's single-use enrollment code. Present only on the scan that
  /// creates the device token.
  final String code;
  final int expires;

  static Pairing? parse(String raw) {
    final uri = Uri.tryParse(raw.trim());
    if (uri == null ||
        uri.scheme != 'remote-come-troll' ||
        uri.host != 'pair') {
      return null;
    }
    final Map<String, String> query;
    try {
      query = uri.queryParameters;
    } on FormatException {
      return null;
    } on ArgumentError {
      return null;
    }
    if (query['v'] != '3') return null;
    final ticket = query['ticket'] ?? '';
    if (!ticket.startsWith('endpoint') ||
        ticket.length <= 40 ||
        ticket.length > 2048 ||
        ticket.contains(RegExp(r'\s'))) {
      return null;
    }
    final port = int.tryParse(query['port'] ?? '');
    if (port == null || port < 1 || port > 65535) return null;
    final code = query['code'] ?? '';
    if (code.isNotEmpty && !RegExp(r'^[0-9a-f]{16,64}$').hasMatch(code)) {
      return null;
    }
    final expires = int.tryParse(query['expires'] ?? '') ?? 0;
    return Pairing(
      ticket: ticket,
      port: port,
      code: code,
      expires: expires < 0 ? 0 : expires,
    );
  }

  String toUri() {
    final parameters = {'v': '3', 'ticket': ticket, 'port': '$port'};
    if (code.isNotEmpty) {
      parameters['code'] = code;
      if (expires > 0) parameters['expires'] = '$expires';
    }
    return Uri(
      scheme: 'remote-come-troll',
      host: 'pair',
      queryParameters: parameters,
    ).toString();
  }

  /// The saved form never keeps a spent, single-use code.
  String toStoredUri() => Uri(
    scheme: 'remote-come-troll',
    host: 'pair',
    queryParameters: {'v': '3', 'ticket': ticket, 'port': '$port'},
  ).toString();
}
