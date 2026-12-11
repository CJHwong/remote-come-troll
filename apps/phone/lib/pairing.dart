/// A saved way to reach the computer.
///
/// Version 1 carries a tailcat address. Version 3 carries a dumbpipe ticket.
/// The ticket is the address, so both kinds keep the same port field.
class Pairing {
  const Pairing({this.addr = '', this.ticket = '', required this.port});

  final String addr;
  final String ticket;
  final int port;

  bool get dumbpipe => ticket.isNotEmpty;
  bool get tailcat => addr.isNotEmpty;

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
    final port = int.tryParse(query['port'] ?? '');
    if (port == null || port < 1 || port > 65535) return null;
    if (query['v'] == '3') {
      final ticket = query['ticket'] ?? '';
      if (!ticket.startsWith('endpoint') ||
          ticket.length <= 40 ||
          ticket.length > 2048 ||
          ticket.contains(RegExp(r'\s'))) {
        return null;
      }
      return Pairing(ticket: ticket, port: port);
    }
    if (query['v'] != '1') return null;
    final addr = query['addr'] ?? '';
    if (addr.length < 8 || addr.length > 2048 || addr.contains(RegExp(r'\s'))) {
      return null;
    }
    return Pairing(addr: addr, port: port);
  }

  String toUri() => Uri(
    scheme: 'remote-come-troll',
    host: 'pair',
    queryParameters: dumbpipe
        ? {'v': '3', 'ticket': ticket, 'port': '$port'}
        : {'v': '1', 'addr': addr, 'port': '$port'},
  ).toString();
}
