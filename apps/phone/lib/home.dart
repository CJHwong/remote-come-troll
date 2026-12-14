import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'browser_page.dart';
import 'palette.dart';
import 'pairing.dart';
import 'probe.dart';
import 'scanner.dart';
import 'transport.dart';

class HomePage extends StatefulWidget {
  const HomePage({super.key, this.transport, this.probe});

  final PipeTransport? transport;
  final Future<bool> Function(int)? probe;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  static const _storage = FlutterSecureStorage();
  static const _key = 'pairing';
  static const _tokenKey = 'device_token';

  late final DumbpipeTransport _dumbpipe = DumbpipeTransport();
  int _connectionVersion = 0;
  Pairing? _pairing;
  bool _loading = true;
  bool _busy = false;
  bool _connected = false;
  String _problem = '';
  String _detail = '';

  PipeTransport get _pipe => widget.transport ?? _dumbpipe;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    Pairing? pairing;
    try {
      final raw = await _storage.read(key: _key);
      pairing = raw == null ? null : Pairing.parse(raw);
    } on Object {
      pairing = null;
    }
    if (!mounted) return;
    setState(() {
      _pairing = pairing;
      _loading = false;
    });
    if (pairing != null) await _connect(pairing, open: true);
  }

  bool _current(int version) => mounted && version == _connectionVersion;

  Future<void> _connect(Pairing pairing, {bool open = false}) async {
    final version = ++_connectionVersion;
    setState(() {
      _busy = true;
      _connected = false;
      _problem = '';
      _detail = '';
    });
    try {
      var token = await _storedToken(pairing);
      await _pipe.start(
        pairing.ticket,
        pairing.port,
        token: token,
        code: pairing.code,
      );
      if (!_current(version)) return;
      final reachable =
          await (widget.probe?.call(pairing.port) ??
              waitForPage(pairing.port, current: () => _current(version)));
      if (!_current(version)) return;
      if (!reachable) throw StateError('The page did not answer.');
      final enrolled = await _pipe.enrolledToken();
      var saved = pairing;
      if (enrolled != null) {
        await _storage.write(
          key: _tokenKey,
          value: DeviceToken.encode(pairing.ticket, enrolled),
        );
        token = enrolled;
        // The pairing code is single-use. Keep the way back, not the code.
        await _storage.write(key: _key, value: pairing.toStoredUri());
        saved = Pairing.parse(pairing.toStoredUri()) ?? pairing;
        if (mounted) setState(() => _pairing = saved);
      }
      if (token == null) {
        throw StateError(
          'The computer did not issue a device token. Scan a new code.',
        );
      }
      if (!_current(version)) return;
      setState(() => _connected = true);
      if (open) await _pushBrowser(saved, token);
    } on TransportError catch (error) {
      if (!_current(version)) return;
      await _pipe.stop();
      if (!_current(version)) return;
      setState(() {
        _connected = false;
        _problem = error.message.contains('code -3')
            ? 'The saved ticket is no longer valid.'
            : 'Could not reach the computer.';
        _detail = error.message;
      });
    } on Object catch (error) {
      if (!_current(version)) return;
      if (kDebugMode) debugPrint('Connect failed: $error');
      await _pipe.stop();
      if (!_current(version)) return;
      setState(() {
        _connected = false;
        _problem = 'Could not reach the computer.';
        _detail = error is StateError
            ? error.message
            : 'The connection did not answer.';
      });
    } finally {
      if (_current(version)) setState(() => _busy = false);
    }
  }

  Future<void> _pushBrowser(Pairing pairing, String? token) async {
    if (!mounted) return;
    final action = await Navigator.of(context).push<String>(
      MaterialPageRoute(
        builder: (_) => BrowserPage(
          port: pairing.port,
          token: token,
          restart: () => _restart(pairing),
          pairingUri: pairing.toUri(),
        ),
      ),
    );
    if (!mounted) return;
    if (action == 'scan') {
      await _scan(resume: pairing);
    } else if (action == 'disconnect') {
      await _forget();
    } else if (action == 'offline' || action == null) {
      await _lost();
    }
  }

  /// The token for this computer only. A token issued for another ticket
  /// stays in storage and is never sent here.
  Future<String?> _storedToken(Pairing pairing) async {
    try {
      final raw = await _storage.read(key: _tokenKey);
      return DeviceToken.forTicket(raw, pairing.ticket);
    } on Object {
      return null;
    }
  }

  Future<void> _restart(Pairing pairing) async {
    final token = await _storedToken(pairing);
    await _pipe.start(
      pairing.ticket,
      pairing.port,
      token: token,
      code: pairing.code,
    );
  }

  Future<void> _lost() async {
    await _pipe.stop();
    if (!mounted) return;
    setState(() {
      _connected = false;
      _problem = 'The connection ended.';
      _detail = 'The computer stopped answering.';
    });
  }

  Future<void> _cancel() async {
    _connectionVersion++;
    await _pipe.stop();
    if (!mounted) return;
    setState(() {
      _busy = false;
      _connected = false;
      _problem = 'Connection cancelled.';
      _detail = 'No answer arrived from the computer.';
    });
  }

  Future<void> _scan({Pairing? resume}) async {
    final raw = await Navigator.of(
      context,
    ).push<String>(MaterialPageRoute(builder: (_) => const ScannerPage()));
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
        title: const Text('Paste pairing link'),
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
            child: const Text('Use link'),
          ),
        ],
      ),
    );
    if (mounted && raw != null) await _acceptCode(raw);
  }

  Future<void> _acceptCode(String raw) async {
    final pairing = Pairing.parse(raw);
    if (pairing == null) {
      setState(() {
        _problem = 'Enter a valid pairing link for this app.';
        _detail = 'Open Connect on the computer and scan its code again.';
        _connected = false;
        _busy = false;
      });
      return;
    }
    await _storage.write(key: _key, value: pairing.toUri());
    if (!mounted) return;
    setState(() => _pairing = pairing);
    await _connect(pairing, open: true);
  }

  Future<void> _forget() async {
    _connectionVersion++;
    setState(() {
      _pairing = null;
      _busy = false;
      _connected = false;
      _problem = '';
      _detail = '';
    });
    await _pipe.stop();
    await _storage.delete(key: _key);
    await _storage.delete(key: _tokenKey);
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
          'Remote Come Troll',
          style: Theme.of(context).textTheme.bodySmall?.copyWith(
            color: ink,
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
                      'Connect to your lair',
                      style: theme.textTheme.headlineMedium,
                      textAlign: TextAlign.center,
                    ),
                    const SizedBox(height: 12),
                    Text(
                      _problem.isNotEmpty
                          ? _problem
                          : 'Scan the pairing code shown in the Connect panel on your computer.',
                      style: theme.textTheme.bodyLarge?.copyWith(color: ink2),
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
                      label: const Text('Scan the pairing code'),
                    ),
                    const SizedBox(height: 10),
                    OutlinedButton(
                      onPressed: _busy ? null : _paste,
                      child: const Text('Paste a pairing link'),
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
                border: Border.all(color: line),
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
        color: surface,
        border: Border.all(color: line),
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            'ON THE COMPUTER',
            style: theme.textTheme.bodySmall?.copyWith(
              fontSize: 10,
              letterSpacing: 1.1,
              fontWeight: FontWeight.w600,
            ),
          ),
          step('1', 'Open Connect in the menu bar.'),
          step('2', 'Turn on remote access.'),
          step('3', 'Scan the code with this phone.'),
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
            const SizedBox(
              width: 34,
              height: 34,
              child: CircularProgressIndicator(strokeWidth: 2, color: green),
            ),
            const SizedBox(height: 24),
            Text('Connecting to your lair', style: theme.textTheme.bodyLarge),
            const SizedBox(height: 8),
            Text(
              'The first relay connection can take a few seconds.',
              style: theme.textTheme.bodySmall,
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 16),
            TextButton(onPressed: _cancel, child: const Text('Cancel')),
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
                border: Border.all(color: line),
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
          'CHECK',
          style: theme.textTheme.bodySmall?.copyWith(
            fontSize: 10,
            letterSpacing: 1.1,
            fontWeight: FontWeight.w600,
          ),
        ),
        check('The Mac is awake.'),
        check('Remote access is on.'),
        check('The phone has a network.'),
      ],
    );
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
                    const Align(
                      alignment: Alignment.centerLeft,
                      child: Icon(Icons.error_outline, size: 42, color: amber),
                    ),
                    const SizedBox(height: 16),
                    Text(
                      _problem.isEmpty
                          ? 'Could not reach the computer.'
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
                        color: surface,
                        border: Border.all(color: line),
                        borderRadius: BorderRadius.circular(8),
                      ),
                      child: Text(
                        _detail.isEmpty
                            ? 'The saved ticket did not work.'
                            : _detail,
                        style: theme.textTheme.bodySmall,
                      ),
                    ),
                    const SizedBox(height: 20),
                    FilledButton(
                      onPressed: _busy || _pairing == null
                          ? null
                          : () => _connect(_pairing!, open: true),
                      child: const Text('Retry'),
                    ),
                    const SizedBox(height: 10),
                    OutlinedButton(
                      onPressed: _busy ? null : () => _scan(),
                      child: const Text('Scan a new code'),
                    ),
                    TextButton(
                      onPressed: _busy ? null : _forget,
                      child: const Text('Disconnect'),
                    ),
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
    if (_pairing == null) return _onboarding();
    if (_busy || _connected) return _connecting();
    return _errorView();
  }
}
