import 'dart:convert';

/// What a session wants from a person. The computer decides it.
enum Kind { needs, failed, finished, working, quiet }

/// One session, as the computer's background stream names it. It holds no message text.
class SessionState {
  const SessionState({
    required this.id,
    required this.host,
    required this.title,
    required this.paneId,
    required this.kind,
    this.detail = '',
    this.mark = '',
    this.askedAt = 0,
  });

  final String id, host, title, paneId, detail;
  final Kind kind;

  /// Names the question or the reply that calls. The same mark never calls twice.
  final String mark;

  /// When it was asked, in seconds, by the clock of the session's computer. A message from
  /// another agent has no time here.
  final int askedAt;

  String get key => '$host/$id';
  bool get calls =>
      kind == Kind.needs || kind == Kind.failed || kind == Kind.finished;
}

/// The sessions in one frame of the stream, or null when the computer is too old to
/// send this form. Such a computer answers with the page's own, larger frame.
List<SessionState>? readSessions(String data) {
  final Object? decoded = jsonDecode(data);
  final rows = decoded is Map ? decoded['sessions'] : null;
  if (rows is! List || decoded is! Map || decoded.containsKey('selected')) {
    return null;
  }
  String text(Object? value) => value is String ? value : '';
  return [
    for (final row in rows.whereType<Map<String, dynamic>>())
      SessionState(
        id: text(row['id']),
        host: text(row['host']),
        title: text(row['title']),
        paneId: text(row['paneId']),
        detail: text(row['detail']),
        // A later computer may name a state that this app does not know.
        kind: Kind.values.asNameMap()[row['kind']] ?? Kind.quiet,
        mark: row['mark'] == null ? '' : jsonEncode(row['mark']),
        askedAt: switch (row['mark']) {
          {'at': final int at} => at,
          _ => 0,
        },
      ),
  ];
}

/// The notification for one session.
class Alert {
  const Alert(this.session, this.text);

  final SessionState session;
  final String text;
}

/// What the notification list must show after one frame.
class Board {
  const Board({
    required this.alerts,
    required this.unread,
    required this.title,
    required this.lines,
  });

  /// The new ones. Each makes a sound.
  final List<Alert> alerts;

  /// Every session that still waits. A notification for any other session goes away.
  final Set<String> unread;

  /// The permanent notification.
  final String title;
  final List<String> lines;
}

/// Compares each frame with the ones before it.
class Alerts {
  Alerts({DateTime Function()? clock}) : _clock = clock ?? DateTime.now;

  final DateTime Function() _clock;

  /// The last mark that called, per session. It stays when a session leaves the list,
  /// because a computer that drops out for a moment brings the same marks back.
  final Map<String, String> _told = {};
  final Map<String, DateTime> _started = {};

  /// The kind of each session in the last frame.
  Map<String, Kind> _last = {};

  /// Read one frame. While the person looks at the app ([watching]) nothing calls:
  /// the list on the screen says it already.
  Board read(List<SessionState> sessions, {required bool watching}) {
    final alerts = <Alert>[];
    for (final session in sessions) {
      _time(session);
      if (!session.calls) continue;
      final fresh = _told[session.key] != session.mark;
      _told[session.key] = session.mark;
      if (fresh && !watching) alerts.add(Alert(session, _call(session)));
    }
    final keys = {for (final session in sessions) session.key};
    _started.removeWhere((key, _) => !keys.contains(key));
    _last = {for (final session in sessions) session.key: session.kind};
    return Board(
      alerts: alerts,
      unread: {
        for (final session in sessions)
          if (session.calls) session.key,
      },
      title: _title(sessions),
      lines: _lines(sessions),
    );
  }

  /// The computer does not say when the work began, so this is the moment the phone saw
  /// it begin. A session that already worked in the first frame gets no time.
  void _time(SessionState session) {
    final before = _last[session.key];
    if (session.kind != Kind.working) {
      _started.remove(session.key);
    } else if (before != null && before != Kind.working) {
      _started[session.key] = _clock();
    }
  }

  String _call(SessionState session) => switch (session.kind) {
    Kind.needs => switch (session.detail) {
      'permission' => 'Asks for permission',
      'message' => 'A message from another agent waits for you',
      _ => 'Has a question',
    },
    Kind.failed => 'Failed',
    _ => 'Finished',
  };

  String _title(List<SessionState> sessions) {
    int count(Kind kind) =>
        sessions.where((session) => session.kind == kind).length;
    final needs = count(Kind.needs);
    final parts = [
      if (needs > 0) needs == 1 ? '1 needs you' : '$needs need you',
      if (count(Kind.failed) > 0) '${count(Kind.failed)} failed',
      if (count(Kind.finished) > 0) '${count(Kind.finished)} finished',
      if (count(Kind.working) > 0) '${count(Kind.working)} working',
    ];
    return parts.isEmpty ? 'Nothing is running' : parts.join(', ');
  }

  List<String> _lines(List<SessionState> sessions) {
    final shown = sessions.where((s) => s.kind != Kind.quiet).toList()
      ..sort((a, b) => a.kind.index.compareTo(b.kind.index));
    return [
      for (final session in shown) '${session.title}: ${_state(session)}',
    ];
  }

  /// A clock time stays right. A duration would need a new notification each minute,
  /// and each one wakes the phone.
  String _state(SessionState session) {
    final started = _started[session.key];
    return switch (session.kind) {
      Kind.needs => 'needs you',
      Kind.failed => 'failed',
      Kind.finished => 'finished',
      _ when started == null => 'working',
      _ =>
        'working since ${started.hour.toString().padLeft(2, '0')}:'
            '${started.minute.toString().padLeft(2, '0')}',
    };
  }
}
