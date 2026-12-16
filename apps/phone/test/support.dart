import 'package:remote_come_troll_phone/connections.dart';
import 'package:remote_come_troll_phone/transport.dart';

/// Secure storage stand-in. A second store over the same map is an app restart.
class MemoryStore implements SecretStore {
  MemoryStore([Map<String, String>? values]) : values = values ?? {};

  final Map<String, String> values;
  int writes = 0;

  @override
  Future<String?> read(String key) async => values[key];

  @override
  Future<void> write(String key, String value) async {
    writes++;
    values[key] = value;
  }

  @override
  Future<void> delete(String key) async {
    values.remove(key);
  }
}

/// A ticket for computer [letter]. [variant] changes the ticket text, as a
/// new relay or address does, while the endpoint id stays the same.
String ticketFor(String letter, {String variant = ''}) =>
    'endpoint${letter * 53}$variant';

/// The fake endpoint id: the computer letter repeated. The real one comes
/// from rct_ticket_endpoint, which has its own Rust test.
Future<String?> fakeEndpoint(String ticket) async {
  if (!ticket.startsWith('endpoint') || ticket.length < 9) return null;
  final letter = ticket[8];
  return RegExp(r'^[0-9a-f]$').hasMatch(letter) ? letter * 64 : null;
}

String endpointFor(String letter) => letter * 64;

/// The pipe without iroh. Each computer letter decides what enrollment does.
class FakeTransport implements PipeTransport {
  /// The token a code enrolls for each computer letter. Absent means the
  /// computer never answers the enrollment.
  final Map<String, String> issues = {};
  final List<String> started = [];
  void Function(String ticket)? onStart;

  /// What the computer's pipe last said when it refused this phone.
  String? refused;
  String? _token;
  bool _running = false;

  @override
  Future<void> start(
    String ticket,
    int port, {
    String? token,
    String? code,
  }) async {
    started.add(ticket);
    onStart?.call(ticket);
    _running = true;
    _token = token;
    if (code != null && code.isNotEmpty) _token = issues[ticket[8]];
  }

  @override
  Future<void> stop() async {
    _running = false;
    _token = null;
  }

  @override
  bool get running => _running;

  @override
  String? get error => null;

  @override
  Future<String?> enrolledToken() async => _token;

  @override
  Future<String?> refusal() async => refused;

  @override
  Future<String?> endpointId(String ticket) => fakeEndpoint(ticket);
}
