import 'package:remote_come_troll_phone/alerts.dart';
import 'package:remote_come_troll_phone/connections.dart';
import 'package:remote_come_troll_phone/notices.dart';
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

/// The notification list of the phone, without Android.
class FakeNotices implements Notices {
  final List<String> log = [];
  bool permitted = true;
  OpenTarget? tapped;
  void Function()? onOpened;
  void Function(Reply reply)? onReply;

  /// The computer of each alert.
  final List<String> endpoints = [];

  /// The replies the phone still keeps, by computer.
  final Map<String, List<UnsentReply>> kept = {};

  @override
  void listen({
    required void Function() onOpened,
    required void Function(Reply reply) onReply,
    required void Function() onPoke,
  }) {
    this.onOpened = onOpened;
    this.onReply = onReply;
  }

  @override
  Future<bool> allowed() async => permitted;

  @override
  Future<void> live(String title, List<String> lines, String computer) async =>
      log.add('live $title');

  @override
  Future<void> alert(Alert alert, String computer, String endpoint) async {
    endpoints.add(endpoint);
    log.add('alert ${alert.session.title}, ${alert.text}');
  }

  @override
  Future<void> keep(Set<String> unread) async => log.add('keep $unread');

  @override
  Future<void> replied(String request, String? problem) async =>
      log.add('replied $request $problem');

  @override
  Future<List<UnsentReply>> unsent(String endpoint) async => [
    ...?kept[endpoint],
  ];

  @override
  Future<void> discard(String request) async {
    for (final replies in kept.values) {
      replies.removeWhere((reply) => reply.request == request);
    }
  }

  @override
  Future<void> forget(String endpoint) async => kept.remove(endpoint);

  @override
  Future<OpenTarget?> takeOpened() async {
    final target = tapped;
    tapped = null;
    return target;
  }

  @override
  Future<void> awake() async => log.add('awake');

  @override
  Future<void> note(String line) async {}

  @override
  Future<void> stop() async => log.add('stop');
}
