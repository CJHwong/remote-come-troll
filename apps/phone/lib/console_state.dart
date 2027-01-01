import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';

import 'probe.dart';
import 'l10n.dart';

/// Where the open console stands. The transport and the browser session fail
/// separately: a healthy tunnel can carry a page whose session the server
/// forgot, so each has its own states.
enum ConsoleState {
  connecting,
  transportReachable,
  authenticating,
  ready,
  reconnecting,
  authExpired,
  repairRequired,
  revoked,
  incompatibleVersion,
}

/// The states that need the person, not a retry. The app shows native
/// controls for them, whatever the page shows.
const blockingStates = {
  ConsoleState.authExpired,
  ConsoleState.repairRequired,
  ConsoleState.revoked,
  ConsoleState.incompatibleVersion,
};

/// What a refusal from the computer's pipe means for this phone. Null means
/// it is not a refusal of this phone, so the plain offline state stays.
ConsoleState? refusalState(String? refusal) {
  if (refusal == null || refusal.isEmpty) return null;
  // The pipe sends this exact text when the phone is not on its allowlist,
  // which is what a revocation does.
  if (refusal == 'device not enrolled') return ConsoleState.revoked;
  final text = refusal.toLowerCase();
  if (text.contains('pairing code') || text.contains('not enrolled')) {
    return ConsoleState.repairRequired;
  }
  return null;
}

/// The phone-side words for a refusal state.
String refusalMessage(ConsoleState state) => state == ConsoleState.revoked
    ? L10n.t(
        'The computer removed this phone. Show a new pairing code on the computer and scan it to pair again.',
      )
    : L10n.t(
        'The pairing code was refused or has expired. Show a new pairing code on the computer and scan it.',
      );

/// Renews the browser session with the device token for this computer.
///
/// The page reports a lost session with auth-expired. A changed server pid
/// means the same, because sessions live only in server memory. One renewal
/// runs at a time, and a refused token ends renewal until the person acts, so
/// a revoked phone never loops against the server.
class ConsoleSession extends ChangeNotifier {
  ConsoleSession({
    required this.token,
    required this.authenticate,
    this.refusal,
    this.trusted,
    DateTime Function()? clock,
  }) : _clock = clock ?? DateTime.now;

  /// The stored token for this computer, read at each renewal so a token
  /// replaced by a new pairing is the one used.
  final Future<String?> Function() token;

  /// Runs window.rcTrollAuthenticate in the page. Its answer arrives later as
  /// an auth-ok or auth-failed message.
  final Future<void> Function(String token) authenticate;

  /// The pipe's last refusal of this phone. Read when the server stops
  /// answering, so a revoked phone is not shown as offline.
  final Future<String?> Function()? refusal;

  /// Whether the WebView still shows this console's own origin. A message
  /// from any other page must not change the session.
  final Future<bool> Function()? trusted;

  final DateTime Function() _clock;
  static const _settle = Duration(seconds: 5);

  ConsoleState _state = ConsoleState.connecting;
  int? _pid;
  bool _renewing = false;
  DateTime? _renewedAt;
  Timer? _answer;
  Timer? _again;
  int _tries = 0;

  /// The waits before the app signs in again by itself. After the last one, the
  /// person decides, so a session that keeps failing never loops.
  static const retryWaits = [
    Duration(seconds: 2),
    Duration(seconds: 5),
    Duration(seconds: 15),
  ];

  /// How long the page has to answer a renewal. An older page without
  /// rcTrollAuthenticate never answers.
  static const answerTimeout = Duration(seconds: 15);

  ConsoleState get state => _state;

  void _set(ConsoleState next) {
    if (_state == next) return;
    _state = next;
    notifyListeners();
  }

  void pageLoaded() {
    // A renewal sent to the previous document gets no answer. Without this,
    // its timer would mark the new, working page as expired.
    _answer?.cancel();
    _again?.cancel();
    _renewing = false;
    if (blockingStates.contains(_state)) return;
    _set(ConsoleState.ready);
  }

  /// A probe result from the recovery loop. Null means no answer.
  Future<void> health(Health? health) async {
    if (health == null) {
      final refused = refusalState(await _readRefusal());
      if (refused != null) {
        _set(refused);
      } else if (_state == ConsoleState.ready) {
        _set(ConsoleState.reconnecting);
      }
      return;
    }
    if (!health.compatible) {
      _set(ConsoleState.incompatibleVersion);
      return;
    }
    final previous = _pid;
    _pid = health.pid;
    if (_state == ConsoleState.incompatibleVersion) {
      _set(ConsoleState.transportReachable);
    }
    // A refused token stays refused after a restart. Only the person retries.
    final refused =
        _state == ConsoleState.revoked || _state == ConsoleState.repairRequired;
    if (previous != null && previous != health.pid && !refused) {
      _tries = 0;
      await renew();
      return;
    }
    if (_state == ConsoleState.reconnecting ||
        _state == ConsoleState.connecting ||
        _state == ConsoleState.transportReachable) {
      _set(ConsoleState.ready);
    }
  }

  /// A JSON message from the page. Plain strings belong to other features.
  Future<void> message(String raw) async {
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return;
    }
    if (decoded is! Map) return;
    if (!await _fromConsole()) return;
    switch (decoded['type']) {
      case 'auth-expired':
      case 'auth-missing':
        // auth-missing: the page booted with no session, such as after a
        // WebView reload. That is not a refusal, so renew.
        await _expired();
      case 'auth-ok':
        _answer?.cancel();
        _renewing = false;
        _renewedAt = _clock();
        _set(ConsoleState.ready);
      case 'auth-failed':
        final status = decoded['status'];
        _failed(status is int ? status : 0);
    }
  }

  Future<void> _expired() async {
    if (blockingStates.contains(_state) && _state != ConsoleState.authExpired) {
      return;
    }
    if (_again?.isActive ?? false) return;
    final renewedAt = _renewedAt;
    // A session that dies right after a renewal can die again, so wait first.
    if (renewedAt != null && _clock().difference(renewedAt) < _settle) {
      _later();
      return;
    }
    _tries = 0;
    await renew();
  }

  void _failed(int status) {
    _answer?.cancel();
    _renewing = false;
    // Only POST /api/auth refusing the token is a revocation. A 403 there is
    // the request policy (origin or content type), which a new pairing cannot
    // fix, so it waits for a retry like a throttle or a network error.
    if (status == 401) {
      _again?.cancel();
      _set(ConsoleState.revoked);
    } else {
      _later();
    }
  }

  /// Sign in again after a wait, or ask the person when the waits are used up.
  void _later() {
    _again?.cancel();
    if (_tries == retryWaits.length) {
      _set(ConsoleState.authExpired);
      return;
    }
    _set(ConsoleState.authenticating);
    _again = Timer(retryWaits[_tries++], () => unawaited(renew()));
  }

  /// The person came back to the app. A sign-in that failed while the app was
  /// in the background, where Android can hold the network, starts over.
  Future<void> resumed() async {
    if (_state == ConsoleState.authExpired || (_again?.isActive ?? false)) {
      await retry();
    }
  }

  Future<bool> _fromConsole() async {
    final check = trusted;
    if (check == null) return true;
    try {
      return await check();
    } on Object {
      return false;
    }
  }

  Future<String?> _readRefusal() async {
    try {
      return await refusal?.call();
    } on Object {
      return null;
    }
  }

  /// The person asked to try again, so the loop guard starts over.
  Future<void> retry() {
    _renewedAt = null;
    _tries = 0;
    return renew();
  }

  /// Ask the page to open a new session. Safe to call while one is running.
  Future<void> renew() async {
    if (_renewing) return;
    _again?.cancel();
    _renewing = true;
    _set(ConsoleState.authenticating);
    final String? value;
    try {
      value = await token();
    } on Object {
      _renewing = false;
      _set(ConsoleState.repairRequired);
      return;
    }
    if (value == null || value.isEmpty) {
      _renewing = false;
      _set(ConsoleState.repairRequired);
      return;
    }
    _answer?.cancel();
    _answer = Timer(answerTimeout, () {
      if (!_renewing) return;
      _renewing = false;
      _set(ConsoleState.authExpired);
    });
    try {
      await authenticate(value);
    } on Object {
      _answer?.cancel();
      _renewing = false;
      _set(ConsoleState.authExpired);
    }
  }

  @override
  void dispose() {
    _answer?.cancel();
    _again?.cancel();
    super.dispose();
  }
}
