class Pairing {
  const Pairing({required this.addr, required this.port});

  final String addr;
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
    if (query['v'] != '1') return null;
    final addr = query['addr'] ?? '';
    final port = int.tryParse(query['port'] ?? '');
    if (addr.length < 8 || addr.length > 2048 || addr.contains(RegExp(r'\s'))) {
      return null;
    }
    if (port == null || port < 1 || port > 65535) return null;
    return Pairing(addr: addr, port: port);
  }

  String toUri() => Uri(
    scheme: 'remote-come-troll',
    host: 'pair',
    queryParameters: {'v': '1', 'addr': addr, 'port': '$port'},
  ).toString();
}
