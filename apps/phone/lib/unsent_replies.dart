import 'dart:async';

import 'notices.dart';

/// Moves the replies that did not arrive from the phone to the message box of their
/// session. It works for one computer only.
class UnsentReplies {
  UnsentReplies(this._notices, this._endpoint, {required this.onPlaced});

  final Notices _notices;
  final String _endpoint;
  final void Function(UnsentReply reply) onPlaced;

  /// A page that just loaded needs a moment before it has its sessions.
  static const _attempts = 15;
  static const _pause = Duration(seconds: 1);

  bool _running = false;
  bool _closed = false;

  /// Give each reply to [place]. It answers true when the message box has the text,
  /// false when the page does not list the session, and null when the page is too old
  /// to take a text. Only a true answer deletes the phone's copy.
  Future<void> deliver(Future<bool?> Function(UnsentReply reply) place) async {
    if (_running) return;
    _running = true;
    try {
      for (var attempt = 0; attempt < _attempts && !_closed; attempt++) {
        if (await _pass(place)) return;
        await Future<void>.delayed(_pause);
      }
    } finally {
      _running = false;
    }
  }

  /// True when nothing is left to try.
  Future<bool> _pass(Future<bool?> Function(UnsentReply reply) place) async {
    var done = true;
    for (final reply in await _notices.unsent(_endpoint)) {
      final placed = await place(reply);
      if (placed == null) return true;
      if (!placed) {
        done = false;
        continue;
      }
      await _notices.discard(reply.request);
      onPlaced(reply);
    }
    return done;
  }

  void close() => _closed = true;
}
