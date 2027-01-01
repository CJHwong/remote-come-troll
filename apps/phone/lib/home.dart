import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import 'browser_page.dart';
import 'connection_controls.dart';
import 'connections.dart';
import 'l10n.dart';
import 'console_state.dart';
import 'notices.dart';
import 'palette.dart';
import 'pairing.dart';
import 'probe.dart';
import 'scanner.dart';
import 'session_watcher.dart';
import 'transport.dart';

class HomePage extends StatefulWidget {
  const HomePage({
    super.key,
    this.transport,
    this.probe,
    this.store,
    this.checkToken,
    this.console,
    this.scanner,
    this.notices,
  });

  final PipeTransport? transport;
  final Future<bool> Function(int)? probe;

  /// Where saved connections live. Tests pass a map-backed store.
  final SecretStore? store;

  /// Asks the computer whether a device token works. Returns the HTTP status.
  final Future<TokenCheck> Function(int port, String token)? checkToken;

  /// Wraps the console page. Tests replace the WebView with plain widgets.
  final Widget Function(BrowserPage page)? console;

  /// Reads a pairing link. Tests replace the camera.
  final Future<String?> Function(BuildContext context)? scanner;

  /// The notifications of the phone. Tests replace them.
  final Notices? notices;

  @override
  State<HomePage> createState() => _HomePageState();
}

/// A connection attempt that must not be saved. The message is for the person.
class _Refused implements Exception {
  const _Refused(this.message);

  final String message;
}

class _HomePageState extends State<HomePage> {
  late final DumbpipeTransport _dumbpipe = DumbpipeTransport();
  late final ConnectionStore _store = ConnectionStore(
    widget.store ?? const SecureSecretStore(),
    endpointOf: _pipe.endpointId,
  );
  int _connectionVersion = 0;
  Connections _connections = const Connections();

  /// The pairing being opened, or the last one that failed.
  Pairing? _attempt;

  /// The working connection kept after a new pairing failed.
  SavedConnection? _fallback;
  bool _loading = true;
  bool _busy = false;
  bool _connected = false;
  String _problem = '';
  String _detail = '';

  late final Notices _notices = widget.notices ?? AndroidNotices();

  PipeTransport get _pipe => widget.transport ?? _dumbpipe;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      _connections = await _store.load();
    } on Object catch (error) {
      if (kDebugMode) debugPrint('Saved connections unreadable: $error');
      if (!mounted) return;
      setState(() {
        _loading = false;
        _problem = L10n.t('Could not read the saved connections.');
        _detail = error is TransportError
            ? error.message
            : L10n.t('Scan a pairing code to connect again.');
      });
      return;
    }
    if (!mounted) return;
    setState(() => _loading = false);
    final current = _connections.current;
    if (current != null) await _connect(current.pairing, open: true);
  }

  bool _current(int version) => mounted && version == _connectionVersion;

  /// Open [pairing]. A scanned pairing is only a candidate: its link and
  /// token are saved together, in one write, after the computer accepts the
  /// token. Until then the previous connection stays saved and active.
  Future<void> _connect(Pairing pairing, {bool open = false}) async {
    final version = ++_connectionVersion;
    final previous = _connections.current;
    setState(() {
      _attempt = pairing;
      _busy = true;
      _connected = false;
      _problem = '';
      _detail = '';
    });
    try {
      final entry = await _establish(pairing, version);
      if (entry == null || !_current(version)) return;
      final saved = await _store.commit(_connections, entry);
      // Promoted. A kill before this delete leaves a staged copy of the
      // saved token, which the next start skips.
      await _store.dropStaged();
      if (!_current(version)) return;
      setState(() {
        _connections = saved;
        _attempt = entry.pairing;
        _fallback = null;
        _connected = true;
      });
      if (pairing.code.isNotEmpty) await _offerReplacement(entry);
      if (!_current(version)) return;
      if (open) await _pushBrowser(entry);
    } on Object catch (error) {
      if (!_current(version)) return;
      if (kDebugMode) debugPrint('Connect failed: $error');
      await _pipe.stop();
      if (!_current(version)) return;
      _showFailure(pairing, previous, error);
    } finally {
      if (_current(version)) setState(() => _busy = false);
    }
  }

  /// Rotate address gives a computer a new endpoint id, so its old entry here is dead.
  /// Two computers can also share one name, so only the person can tell.
  Future<void> _offerReplacement(SavedConnection entry) async {
    final old = _connections.others().where(
      (saved) => entry.name != null && saved.name == entry.name,
    );
    for (final saved in old.toList()) {
      if (!mounted) return;
      final replace = await showDialog<bool>(
        context: context,
        builder: (context) => _replaceDialog(context, saved),
      );
      if (replace != true) continue;
      final next = await _store.remove(_connections, saved.endpoint);
      await _dropUnsent(saved.endpoint);
      if (!mounted) return;
      setState(() => _connections = next);
    }
  }

  Widget _replaceDialog(
    BuildContext context,
    SavedConnection old,
  ) => AlertDialog(
    title: Text(L10n.t('Replace the old entry?')),
    content: Text(
      L10n.t(
        '{label} has the same name. After Rotate address on the computer, the old entry no longer connects.',
        {'label': old.label},
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.pop(context, false),
        child: Text(L10n.t('Keep both')),
      ),
      TextButton(
        onPressed: () => Navigator.pop(context, true),
        child: Text(L10n.t('Replace')),
      ),
    ],
  );

  /// Start the forward and prove the token. Returns the entry to save, or
  /// null when a newer attempt replaced this one.
  Future<SavedConnection?> _establish(Pairing pairing, int version) async {
    if (pairing.code.isNotEmpty &&
        pairing.expires > 0 &&
        pairing.expires < DateTime.now().millisecondsSinceEpoch) {
      throw _Refused(
        L10n.t('This pairing code expired. Show a new code on the computer.'),
      );
    }
    final endpoint = await _pipe.endpointId(pairing.ticket);
    if (endpoint == null) {
      throw _Refused(L10n.t('This pairing link is not valid. Scan it again.'));
    }
    // A new code asks for a new token. Otherwise use this computer's token.
    final stored = _connections.entries[endpoint]?.token;
    final token = pairing.code.isEmpty ? stored : null;
    if (token == null && pairing.code.isEmpty) {
      throw _Refused(
        L10n.t('This phone has no token for this computer. Scan a new code.'),
      );
    }
    await _pipe.start(
      pairing.ticket,
      pairing.port,
      token: token,
      code: pairing.code,
    );
    if (!_current(version)) return null;
    final reachable =
        await (widget.probe?.call(pairing.port) ??
            waitForPage(pairing.port, current: () => _current(version)));
    if (!_current(version)) return null;
    if (!reachable) {
      final refused = refusalState(await _pipe.refusal());
      if (refused != null) throw _Refused(refusalMessage(refused));
      throw StateError(L10n.t('The page did not answer.'));
    }
    final issued = await _pipe.enrolledToken() ?? token;
    if (issued == null) {
      throw _Refused(
        L10n.t('The computer did not issue a device token. Scan a new code.'),
      );
    }
    // Write the new token down before anything can fail. The saved one stays
    // until the computer confirms the new one.
    if (pairing.code.isNotEmpty) await _store.stage(endpoint, issued);
    final (accepted, host) = await _acceptedToken(
      pairing.port,
      pairing.code.isNotEmpty ? [issued] : await _candidates(endpoint, issued),
    );
    if (!_current(version)) return null;
    return SavedConnection(
      endpoint: endpoint,
      // The pairing code is single-use. Keep the way back, not the code.
      pairing: Pairing(ticket: pairing.ticket, port: pairing.port),
      token: accepted,
      name: hostLabel(host) ?? _connections.entries[endpoint]?.name,
    );
  }

  /// The tokens to try for a saved computer: a staged one first, because an
  /// interrupted re-pair may have made the saved one dead on the computer.
  Future<List<String>> _candidates(String endpoint, String saved) async {
    final staged = await _store.staged(endpoint);
    return [if (staged != null && staged != saved) staged, saved];
  }

  /// The first token the computer accepts, and the host name it reports. A
  /// refused staged token is dropped. Any answer other than 200, 401 or 403
  /// keeps the staged token for the next start and fails this attempt.
  Future<(String, String?)> _acceptedToken(
    int port,
    List<String> tokens,
  ) async {
    final check = widget.checkToken ?? checkDeviceToken;
    for (final candidate in tokens) {
      final answer = await check(port, candidate);
      final status = answer.status;
      if (status == 200) return (candidate, answer.host);
      if (status != 401 && status != 403) {
        throw StateError(L10n.t('The computer did not confirm.'));
      }
      if (candidate != tokens.last) await _store.dropStaged();
    }
    await _store.dropStaged();
    throw _Refused(
      L10n.t('The computer refused this phone. Scan a new code to pair again.'),
    );
  }

  void _showFailure(Pairing pairing, SavedConnection? previous, Object error) {
    final String problem;
    final String detail;
    if (error is _Refused) {
      problem = L10n.t('Could not connect with this pairing.');
      detail = error.message;
    } else if (error is TransportError) {
      problem = error.message.contains('code -3')
          ? L10n.t('The saved ticket is no longer valid.')
          : L10n.t('Could not reach the computer.');
      detail = error.message;
    } else {
      problem = L10n.t('Could not reach the computer.');
      detail = error is StateError
          ? error.message
          : L10n.t('The connection did not answer.');
    }
    final kept = previous != null && previous.pairing.ticket != pairing.ticket
        ? previous
        : null;
    setState(() {
      _connected = false;
      _fallback = kept;
      _problem = kept == null
          ? problem
          : L10n.t('Could not pair with this computer.');
      _detail = kept == null
          ? detail
          : L10n.t('{detail} Your connection to {label} is unchanged.', {
              'detail': detail,
              'label': kept.label,
            });
    });
  }

  Future<void> _pushBrowser(SavedConnection entry) async {
    if (!mounted) return;
    final watcher = SessionWatcher(
      port: entry.pairing.port,
      token: () => _tokenFor(entry.endpoint),
      restart: () => _restart(entry.endpoint),
      computer: entry.label,
      endpoint: entry.endpoint,
      notices: _notices,
    );
    unawaited(watcher.start());
    final page = BrowserPage(
      port: entry.pairing.port,
      opened: watcher.opened,
      notices: _notices,
      endpoint: entry.endpoint,
      token: () => _tokenFor(entry.endpoint),
      restart: () => _restart(entry.endpoint),
      refusal: _pipe.refusal,
      saved: [
        for (final other in _connections.others())
          SavedTarget(other.endpoint, other.label),
      ],
    );
    final action = await Navigator.of(context).push<String>(
      MaterialPageRoute(builder: (_) => widget.console?.call(page) ?? page),
    );
    // The leaving page still listens until its transition ends.
    unawaited(watcher.close());
    if (!mounted) return;
    await _afterConsole(entry, action);
  }

  Future<void> _afterConsole(SavedConnection entry, String? action) async {
    if (action == 'scan') {
      await _scan(resume: entry.pairing);
    } else if (action == 'disconnect') {
      await _forget(entry.endpoint);
    } else if (action == 'reconnect') {
      await _connect(entry.pairing, open: true);
    } else if (action != null && action.startsWith('switch:')) {
      await _open(action.substring('switch:'.length));
    } else {
      await _lost();
    }
  }

  /// Read from storage at each use, so a token replaced by a new pairing for
  /// the same computer reaches the console. A token for another computer is
  /// never returned here.
  Future<String?> _tokenFor(String endpoint) async {
    final connections = await _store.load();
    return connections.entries[endpoint]?.token;
  }

  Future<void> _restart(String endpoint) async {
    final entry = _connections.entries[endpoint];
    if (entry == null) {
      throw StateError(L10n.t('This computer is no longer saved.'));
    }
    await _pipe.start(
      entry.pairing.ticket,
      entry.pairing.port,
      token: await _tokenFor(endpoint),
      code: '',
    );
  }

  Future<void> _open(String endpoint) async {
    final entry = _connections.entries[endpoint];
    if (entry == null) return;
    await _connect(entry.pairing, open: true);
  }

  Future<void> _lost() async {
    await _pipe.stop();
    if (!mounted) return;
    setState(() {
      _connected = false;
      _problem = L10n.t('The connection ended.');
      _detail = L10n.t('The computer stopped answering.');
    });
  }

  Future<void> _cancel() async {
    _connectionVersion++;
    await _pipe.stop();
    if (!mounted) return;
    setState(() {
      _busy = false;
      _connected = false;
      _problem = L10n.t('Connection cancelled.');
      _detail = L10n.t('No answer arrived from the computer.');
    });
  }

  Future<void> _scan({Pairing? resume}) async {
    final scanner = widget.scanner;
    final raw = scanner != null
        ? await scanner(context)
        : await Navigator.of(context).push<String>(
            MaterialPageRoute(builder: (_) => const ScannerPage()),
          );
    if (!mounted) return;
    if (raw != null) {
      await _acceptCode(raw);
    } else if (resume != null) {
      await _connect(resume, open: true);
    }
  }

  Future<void> _paste() async {
    var value = '';
    final raw = await showDialog<String>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(L10n.t('Paste pairing link')),
        content: TextField(
          autofocus: true,
          autocorrect: false,
          enableSuggestions: false,
          onChanged: (input) => value = input,
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: Text(MaterialLocalizations.of(context).cancelButtonLabel),
          ),
          TextButton(
            onPressed: () => Navigator.pop(context, value),
            child: Text(L10n.t('Use link')),
          ),
        ],
      ),
    );
    if (mounted && raw != null) await _acceptCode(raw);
  }

  /// A scanned or pasted link. Nothing is saved here: [_connect] saves it
  /// only after the computer accepts this phone.
  Future<void> _acceptCode(String raw) async {
    final pairing = Pairing.parse(raw);
    if (pairing == null) {
      setState(() {
        _problem = L10n.t('Enter a valid pairing link for this app.');
        _detail = L10n.t(
          'Open Connect on the computer and scan its code again.',
        );
        _connected = false;
        _busy = false;
      });
      return;
    }
    await _connect(pairing, open: true);
  }

  /// Forget [endpoint] only. Other saved computers stay. After a failed
  /// switch the active computer is still the working one, so callers name
  /// the computer to forget instead of taking the active one.
  Future<void> _forget(String endpoint) async {
    _connectionVersion++;
    setState(() {
      _attempt = null;
      _fallback = null;
      _busy = false;
      _connected = false;
      _problem = '';
      _detail = '';
    });
    await _pipe.stop();
    final next = await _store.remove(_connections, endpoint);
    await _dropUnsent(endpoint);
    if (!mounted) return;
    setState(() => _connections = next);
    // A failed computer was removed, and the working one is still active.
    // Go back to it, or the page has no way out.
    final working = next.current;
    if (working != null) await _connect(working.pairing, open: true);
  }

  /// A reply that never arrived is private text, so it goes with its computer.
  Future<void> _dropUnsent(String endpoint) async {
    try {
      await _notices.forget(endpoint);
    } on Exception catch (error) {
      debugPrint('Could not delete unsent replies (${error.runtimeType}).');
    }
  }

  @override
  void dispose() {
    _connectionVersion++;
    _pipe.stop();
    super.dispose();
  }

  Widget _brand() {
    return Row(
      children: [
        Image.asset('assets/logo.png', width: 26, height: 26),
        const SizedBox(width: 10),
        Text(
          L10n.t('Remote Come Troll'),
          style: Theme.of(context).textTheme.bodySmall?.copyWith(
            color: Palette.of(context).ink,
            fontSize: 13,
            letterSpacing: 0.4,
            fontWeight: FontWeight.w600,
          ),
        ),
      ],
    );
  }

  Widget _scaffold({required Widget child}) {
    return Scaffold(
      body: SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(24, 24, 24, 20),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _brand(),
              const SizedBox(height: 28),
              Expanded(child: child),
            ],
          ),
        ),
      ),
    );
  }

  Widget _onboarding() {
    final theme = Theme.of(context);
    return _scaffold(
      child: Column(
        children: [
          Expanded(
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 380),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Text(
                      L10n.t('Connect to your lair'),
                      style: theme.textTheme.headlineMedium,
                      textAlign: TextAlign.center,
                    ),
                    const SizedBox(height: 12),
                    Text(
                      _problem.isNotEmpty
                          ? _problem
                          : L10n.t(
                              'Scan the pairing code shown in the Connect panel on your computer.',
                            ),
                      style: theme.textTheme.bodyLarge?.copyWith(
                        color: Palette.of(context).ink2,
                      ),
                      textAlign: TextAlign.center,
                    ),
                    if (_detail.isNotEmpty) ...[
                      const SizedBox(height: 8),
                      Text(
                        _detail,
                        style: theme.textTheme.bodySmall,
                        textAlign: TextAlign.center,
                      ),
                    ],
                    const SizedBox(height: 28),
                    FilledButton.icon(
                      onPressed: _busy ? null : () => _scan(),
                      icon: const Icon(Icons.qr_code_2, size: 20),
                      label: Text(L10n.t('Scan the pairing code')),
                    ),
                    const SizedBox(height: 10),
                    OutlinedButton(
                      onPressed: _busy ? null : _paste,
                      child: Text(L10n.t('Paste a pairing link')),
                    ),
                    for (final saved in _connections.others())
                      TextButton(
                        onPressed: _busy ? null : () => _open(saved.endpoint),
                        child: Text(
                          L10n.t('Open {label}', {'label': saved.label}),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
          const SizedBox(height: 20),
          _stepsCard(),
        ],
      ),
    );
  }

  Widget _stepsCard() {
    final theme = Theme.of(context);
    Widget step(String number, String text) {
      return Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Container(
              width: 18,
              height: 18,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                border: Border.all(color: Palette.of(context).line),
              ),
              child: Text(
                number,
                style: theme.textTheme.bodySmall?.copyWith(fontSize: 10),
              ),
            ),
            const SizedBox(width: 10),
            Expanded(child: Text(text, style: theme.textTheme.bodySmall)),
          ],
        ),
      );
    }

    return Container(
      width: double.infinity,
      padding: const EdgeInsets.fromLTRB(14, 12, 14, 14),
      decoration: BoxDecoration(
        color: Palette.of(context).surface,
        border: Border.all(color: Palette.of(context).line),
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            L10n.t('ON THE COMPUTER'),
            style: theme.textTheme.bodySmall?.copyWith(
              fontSize: 10,
              letterSpacing: 1.1,
              fontWeight: FontWeight.w600,
            ),
          ),
          step('1', L10n.t('Open Connect in the menu bar.')),
          step('2', L10n.t('Turn on remote access.')),
          step('3', L10n.t('Scan the code with this phone.')),
        ],
      ),
    );
  }

  Widget _connecting() {
    final theme = Theme.of(context);
    return _scaffold(
      child: Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            SizedBox(
              width: 34,
              height: 34,
              child: CircularProgressIndicator(
                strokeWidth: 2,
                color: Palette.of(context).green,
              ),
            ),
            const SizedBox(height: 24),
            Text(
              L10n.t('Connecting to your lair'),
              style: theme.textTheme.bodyLarge,
            ),
            const SizedBox(height: 8),
            Text(
              L10n.t('The first relay connection can take a few seconds.'),
              style: theme.textTheme.bodySmall,
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 16),
            TextButton(onPressed: _cancel, child: Text(L10n.t('Cancel'))),
          ],
        ),
      ),
    );
  }

  Widget _checklist() {
    final theme = Theme.of(context);
    Widget check(String text) {
      return Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Row(
          children: [
            Container(
              width: 14,
              height: 14,
              decoration: BoxDecoration(
                border: Border.all(color: Palette.of(context).line),
                borderRadius: BorderRadius.circular(3),
              ),
            ),
            const SizedBox(width: 10),
            Expanded(child: Text(text, style: theme.textTheme.bodySmall)),
          ],
        ),
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          L10n.t('CHECK'),
          style: theme.textTheme.bodySmall?.copyWith(
            fontSize: 10,
            letterSpacing: 1.1,
            fontWeight: FontWeight.w600,
          ),
        ),
        check(L10n.t('The Mac is awake.')),
        check(L10n.t('Remote access is on.')),
        check(L10n.t('The phone has a network.')),
      ],
    );
  }

  /// Every way out of a failed connection, from the most likely first.
  List<Widget> _recoveryActions() {
    final fallback = _fallback;
    final attempt = _attempt;
    final failed = _savedFor(attempt);
    final others = _connections.others().where(
      (saved) => saved.endpoint != fallback?.endpoint,
    );
    return [
      if (fallback != null)
        FilledButton(
          onPressed: _busy ? null : () => _open(fallback.endpoint),
          child: Text(L10n.t('Return to {label}', {'label': fallback.label})),
        )
      else
        FilledButton(
          onPressed: _busy || attempt == null
              ? null
              : () => _connect(attempt, open: true),
          child: Text(L10n.t('Retry')),
        ),
      const SizedBox(height: 10),
      OutlinedButton(
        onPressed: _busy ? null : () => _scan(),
        child: Text(L10n.t('Scan a new code')),
      ),
      for (final saved in others)
        TextButton(
          onPressed: _busy ? null : () => _open(saved.endpoint),
          child: Text(L10n.t('Switch to {label}', {'label': saved.label})),
        ),
      if (failed != null)
        TextButton(
          onPressed: _busy ? null : () => _forget(failed.endpoint),
          child: Text(L10n.t('Remove {label}', {'label': failed.label})),
        ),
    ];
  }

  /// The saved computer [attempt] reaches, or null for a link that was never
  /// saved, such as a first scan that failed.
  SavedConnection? _savedFor(Pairing? attempt) {
    if (attempt == null) return null;
    for (final saved in _connections.entries.values) {
      if (saved.pairing.ticket == attempt.ticket) return saved;
    }
    return null;
  }

  Widget _errorView() {
    final theme = Theme.of(context);
    return _scaffold(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Expanded(
            child: Center(
              child: SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Align(
                      alignment: Alignment.centerLeft,
                      child: Icon(
                        Icons.error_outline,
                        size: 42,
                        color: Palette.of(context).amber,
                      ),
                    ),
                    const SizedBox(height: 16),
                    Text(
                      _problem.isEmpty
                          ? L10n.t('Could not reach the computer.')
                          : _problem,
                      style: theme.textTheme.headlineMedium?.copyWith(
                        fontSize: 26,
                      ),
                    ),
                    const SizedBox(height: 12),
                    Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 10,
                      ),
                      decoration: BoxDecoration(
                        color: Palette.of(context).surface,
                        border: Border.all(color: Palette.of(context).line),
                        borderRadius: BorderRadius.circular(8),
                      ),
                      child: Text(
                        _detail.isEmpty
                            ? L10n.t('The saved ticket did not work.')
                            : _detail,
                        style: theme.textTheme.bodySmall,
                      ),
                    ),
                    const SizedBox(height: 20),
                    ..._recoveryActions(),
                  ],
                ),
              ),
            ),
          ),
          const SizedBox(height: 16),
          _checklist(),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    if (_loading) {
      return Scaffold(
        body: SafeArea(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(24, 24, 24, 20),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [_brand()],
            ),
          ),
        ),
      );
    }
    if (_connections.current == null && _attempt == null) {
      return _onboarding();
    }
    if (_busy || _connected) return _connecting();
    return _errorView();
  }
}
