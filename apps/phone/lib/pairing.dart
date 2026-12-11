/// A saved way to reach the computer: a dumbpipe ticket and the loopback port.
class Pairing {
  const Pairing({required this.ticket, required this.port});

  final String ticket;
  final int port;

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
    return Pairing(ticket: ticket, port: port);
  }

  String toUri() => Uri(
    scheme: 'remote-come-troll',
    host: 'pair',
    queryParameters: {'v': '3', 'ticket': ticket, 'port': '$port'},
  ).toString();
}
