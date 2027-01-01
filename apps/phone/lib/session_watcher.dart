import 'dart:async';

import 'package:flutter/widgets.dart';

import 'alerts.dart';
import 'l10n.dart';
import 'notices.dart';
import 'session_feed.dart';

/// Watches one computer for as long as its console is open, also behind other apps,
/// and turns what it sees into notifications.
class SessionWatcher with WidgetsBindingObserver {
  SessionWatcher({
    required this.port,
    required this.token,
    required this.computer,
    required this.endpoint,
    required Future<void> Function() restart,
    Notices? notices,
  }) : _notices = notices ?? AndroidNotices() {
    _feed = SessionFeed(
      port: port,
      token: token,
      onData: read,
      onLink: link,
      // In front, the console repairs the forward itself.
      onStuck: () async {
        if (!_watching) await restart();
      },
    );
  }

  final int port;
  final Future<String?> Function() token;

  /// The name of the computer, for the notifications.
  final String computer;

  /// The identity of the computer. Its name can change, and two can share one.
  final String endpoint;
  final Notices _notices;
  late final SessionFeed _feed;
  final Alerts _alerts = Alerts();

  /// The session to open after a tap. The console clears it.
  final ValueNotifier<OpenTarget?> opened = ValueNotifier(null);

  /// The first frame only sets the starting point. What waited before the app started
  /// is on the list, and a call for each of it would be noise.
  bool _began = false;
  bool _running = false;
  bool _closed = false;
  Link? _link;
  int _losses = 0;
  String _shown = '';

  bool get _watching => switch (WidgetsBinding.instance.lifecycleState) {
    AppLifecycleState.resumed || AppLifecycleState.inactive => true,
    _ => false,
  };

  Future<void> start() async {
    WidgetsBinding.instance.addObserver(this);
    _notices.listen(
      onOpened: () => unawaited(_open()),
      onReply: (reply) => unawaited(_send(reply)),
      onPoke: _feed.poke,
    );
    await _safely(_open);
    await _safely(_begin);
  }

  /// Without permission there is nothing to show, so nothing runs.
  Future<void> _begin() async {
    if (_running || _closed || !await _notices.allowed() || _closed) return;
    _running = true;
    await _show(L10n.t('Connecting'), const []);
    _feed.start();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state != AppLifecycleState.resumed) return;
    // The person may have changed the permission in the settings of the phone.
    unawaited(_safely(_begin));
    if (_running) _feed.poke();
  }

  Future<void> _open() async {
    final target = await _notices.takeOpened();
    if (target != null && !_closed) opened.value = target;
  }

  @visibleForTesting
  void read(String data) {
    final sessions = readSessions(data);
    if (sessions == null) {
      _feed.stop();
      unawaited(
        _safely(
          () => _show(L10n.t('No alerts'), [
            L10n.t('Update Remote Come Troll on the computer to get them.'),
          ]),
        ),
      );
      return;
    }
    final board = _alerts.read(sessions, watching: _watching || !_began);
    _began = true;
    unawaited(_safely(() => _publish(board)));
  }

  Future<void> _publish(Board board) async {
    if (_closed) return;
    await _notices.keep(board.unread);
    for (final alert in board.alerts) {
      await _notices.alert(alert, computer, endpoint);
      await _notices.note(
        'alert ${alert.session.kind.name} ${_age(alert.session)}',
      );
    }
    await _show(board.title, board.lines);
  }

  String _age(SessionState session) {
    if (session.askedAt == 0) return 'age=?';
    final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    return 'age=${now - session.askedAt}s';
  }

  Future<void> _show(String title, List<String> lines) async {
    final next = [title, ...lines].join('\n');
    if (_closed || next == _shown) return;
    _shown = next;
    await _notices.live(title, lines, computer);
  }

  @visibleForTesting
  void link(Link link) {
    _losses = link == Link.up ? 0 : _losses + 1;
    final changed = _link != link;
    _link = link;
    unawaited(_safely(() => _tell(link, changed: changed)));
  }

  Future<void> _tell(Link link, {required bool changed}) async {
    if (_closed) return;
    if (changed) await _notices.note('link ${link.name}');
    if (link == Link.refused) {
      await _show(L10n.t('No alerts'), [
        L10n.t('Open the app to connect again.'),
      ]);
    } else if (link == Link.down) {
      if (changed) await _notices.awake();
      // One loss is normal when the phone changes networks.
      if (_losses == 3) {
        await _show(L10n.t('Not connected'), [
          L10n.t('Trying again. Alerts will wait.'),
        ]);
      }
    }
  }

  Future<void> _send(Reply reply) => _safely(() async {
    final secret = await token();
    final problem = secret == null
        ? L10n.t('This phone is not connected to the computer.')
        : await sendReply(
            port,
            secret,
            id: reply.target.id,
            host: reply.target.host,
            paneId: reply.paneId,
            text: reply.text,
            requestId: reply.request,
          );
    await _notices.replied(reply.request, problem);
    await _notices.note(problem == null ? 'reply sent' : 'reply failed');
  });

  /// A notification that fails must not end the stream or the console.
  Future<void> _safely(Future<void> Function() work) async {
    try {
      await work();
    } on Object catch (error) {
      debugPrint('Notifications failed (${error.runtimeType}).');
    }
  }

  Future<void> close() async {
    _closed = true;
    WidgetsBinding.instance.removeObserver(this);
    _feed.stop();
    await _safely(_notices.stop);
  }
}
