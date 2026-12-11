import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'browser_page.dart';
import 'palette.dart';
import 'enrollment.dart';
import 'enrollment_page.dart';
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

  late final TailcatTransport _tailcat = TailcatTransport();
  late final DumbpipeTransport _dumbpipe = DumbpipeTransport();
  int _connectionVersion = 0;
  Pairing? _pairing;
  bool _loading = true;
  bool _busy = false;
  bool _connected = false;
  String _problem = '';
  final TextEditingController _debugAddr = TextEditingController();
  final TextEditingController _debugPort = TextEditingController(text: '8787');

  @override
  void initState() {
    super.initState();
    _load();
  }

  PipeTransport _pipeFor(Pairing pairing) =>
      widget.transport ?? (pairing.dumbpipe ? _dumbpipe : _tailcat);

  String _address(Pairing pairing) =>
      pairing.dumbpipe ? pairing.ticket : pairing.addr;

  Future<void> _stopAll() async {
    await _tailcat.stop();
    await _dumbpipe.stop();
    if (widget.transport != null) await widget.transport!.stop();
  }

  Future<void> _showDeviceKey(TailcatTransport transport) async {
    String message;
    try {
      message = await transport.deviceKey();
    } catch (error) {
      debugPrint('Could not get the device public key: $error');
      message = 'Could not get the device public key.';
    }
    if (!mounted) return;
    await showDialog<void>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Device public key'),
        content: SelectableText(message),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(),
            child: Text(MaterialLocalizations.of(context).closeButtonLabel),
          ),
        ],
      ),
    );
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
    });
    try {
      await _pipeFor(pairing).start(_address(pairing), pairing.port);
      if (!_current(version)) return;
      final reachable =
          await (widget.probe?.call(pairing.port) ??
              waitForPage(pairing.port, current: () => _current(version)));
      if (!_current(version)) return;
      if (!reachable) {
        throw StateError('The page did not answer.');
      }
      if (mounted) setState(() => _connected = true);
      if (open) await _pushBrowser(pairing);
    } catch (error) {
      if (!_current(version)) return;
      if (kDebugMode) debugPrint('Connect failed: $error');
      await _stopAll();
      if (!_current(version)) return;
      setState(() {
        _connected = false;
        _problem =
            'Could not reach the page. Check the computer and the connection.';
      });
    } finally {
      if (_current(version)) setState(() => _busy = false);
    }
  }

  Future<void> _pushBrowser(Pairing pairing) async {
    if (!mounted) return;
    final leaveOffline = await Navigator.of(context).push<bool>(
      MaterialPageRoute(
        builder: (_) => BrowserPage(
          port: pairing.port,
          restart: () =>
              _pipeFor(pairing).start(_address(pairing), pairing.port),
        ),
      ),
    );
    if (leaveOffline == true && mounted) await _lost();
  }

  Future<void> _lost() async {
    await _stopAll();
    if (!mounted) return;
    setState(() {
      _connected = false;
      _problem = 'The connection ended.';
    });
  }

  Future<void> _scan() async {
    final raw = await Navigator.of(
      context,
    ).push<String>(MaterialPageRoute(builder: (_) => const ScannerPage()));
    if (mounted && raw != null) await _acceptCode(raw);
  }

  Future<void> _paste() async {
    var value = '';
    final raw = await showDialog<String>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text('Paste pairing link'),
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
            child: Text('Use link'),
          ),
        ],
      ),
    );
    if (mounted && raw != null) await _acceptCode(raw);
  }

  Future<void> _acceptCode(String raw) async {
    Pairing? pairing = Pairing.parse(raw);
    if (pairing == null) {
      final invite = EnrollmentInvitation.parse(raw);
      if (invite == null) {
        setState(() => _problem = 'Enter a valid pairing link for this app.');
        return;
      }
      pairing = await Navigator.of(context).push<Pairing>(
        MaterialPageRoute(
          builder: (_) =>
              EnrollmentPage(
                invite: invite,
                deviceKey: (widget.transport ?? _tailcat).deviceKey,
              ),
        ),
      );
    }
    if (!mounted || pairing == null) return;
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
    });
    await _stopAll();
    await _storage.delete(key: _key);
  }

  Future<void> _open() async {
    final pairing = _pairing;
    if (pairing == null || _busy) return;
    if (!_connected) await _connect(pairing);
    if (!mounted || _pairing != pairing || !_connected) return;
    await _pushBrowser(_pairing!);
  }

  Future<void> _useDebugCode() async {
    final uri = Uri(
      scheme: 'remote-come-troll',
      host: 'pair',
      queryParameters: {
        'v': '1',
        'addr': _debugAddr.text.trim(),
        'port': _debugPort.text.trim(),
      },
    ).toString();
    final pairing = Pairing.parse(uri);
    if (pairing == null) return;
    await _storage.write(key: _key, value: pairing.toUri());
    if (!mounted) return;
    setState(() => _pairing = pairing);
    await _connect(pairing, open: true);
  }

  @override
  void dispose() {
    _connectionVersion++;
    _stopAll();
    _debugAddr.dispose();
    _debugPort.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final pairing = _pairing;
    final transport = widget.transport ?? _tailcat;
    final theme = Theme.of(context);
    if (_loading) {
      return Scaffold(
        body: SafeArea(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(28, 36, 28, 28),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [_brand()],
            ),
          ),
        ),
      );
    }
    return Scaffold(
      body: SafeArea(
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(28, 36, 28, 28),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _brand(),
              const SizedBox(height: 44),
              Text(
                pairing == null ? 'Connect to your lair' : 'Your lair',
                style: theme.textTheme.headlineMedium,
              ),
              const SizedBox(height: 12),
              if (pairing == null) ...[
                Text(
                  _problem.isEmpty
                      ? 'Scan the pairing code shown in the Connect panel on your computer.'
                      : _problem,
                  style: theme.textTheme.bodyLarge?.copyWith(color: ink2),
                ),
                const SizedBox(height: 32),
                FilledButton(
                  onPressed: _busy ? null : _scan,
                  child: const Text('Scan the pairing code'),
                ),
              ] else ...[
                _RemoteCard(
                  label: _busy
                      ? 'Connecting'
                      : _connected
                      ? 'Connected'
                      : 'Not connected',
                  busy: _busy,
                  connected: _connected,
                  onTap: _busy ? null : _open,
                ),
                if (_problem.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  Text(
                    _problem,
                    style: theme.textTheme.bodySmall?.copyWith(color: ink2),
                  ),
                ],
                const SizedBox(height: 6),
                Row(
                  mainAxisAlignment: MainAxisAlignment.center,
                  children: [
                    TextButton(
                      onPressed: _busy ? null : _scan,
                      style: TextButton.styleFrom(
                        padding: const EdgeInsets.symmetric(horizontal: 14),
                      ),
                      child: const Text('Scan a new code'),
                    ),
                    Container(width: 1, height: 14, color: line),
                    TextButton(
                      onPressed: _forget,
                      style: TextButton.styleFrom(
                        padding: const EdgeInsets.symmetric(horizontal: 14),
                      ),
                      child: const Text('Disconnect'),
                    ),
                  ],
                ),
              ],
              TextButton(
                onPressed: _busy ? null : _paste,
                child: Text('Paste pairing link'),
              ),
              if (transport is TailcatTransport)
                TextButton(
                  onPressed: _busy ? null : () => _showDeviceKey(transport),
                  child: const Text('Device public key'),
                ),
              if (kDebugMode) ...[
                const SizedBox(height: 40),
                const Divider(height: 1, color: line),
                const SizedBox(height: 20),
                TextField(
                  controller: _debugAddr,
                  decoration: const InputDecoration(
                    labelText: 'Address (debug)',
                  ),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _debugPort,
                  decoration: const InputDecoration(labelText: 'Port (debug)'),
                  keyboardType: TextInputType.number,
                ),
                const SizedBox(height: 8),
                TextButton(
                  onPressed: _useDebugCode,
                  child: const Text('Use this code'),
                ),
              ],
            ],
          ),
        ),
      ),
    );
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
}

class _RemoteCard extends StatelessWidget {
  const _RemoteCard({
    required this.label,
    required this.busy,
    required this.connected,
    this.onTap,
  });

  final String label;
  final bool busy;
  final bool connected;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Material(
      color: surface,
      borderRadius: BorderRadius.circular(14),
      child: InkWell(
        onTap: onTap,
        borderRadius: BorderRadius.circular(14),
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 18),
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(14),
            border: Border.all(color: line),
          ),
          child: Row(
            children: [
              if (busy)
                const SizedBox(
                  width: 14,
                  height: 14,
                  child: CircularProgressIndicator(
                    strokeWidth: 1.6,
                    color: amber,
                  ),
                )
              else
                Container(
                  width: 8,
                  height: 8,
                  decoration: BoxDecoration(
                    color: connected ? green : line,
                    shape: BoxShape.circle,
                  ),
                ),
              const SizedBox(width: 14),
              Expanded(
                child: Text(
                  label,
                  style: theme.textTheme.bodyLarge?.copyWith(
                    fontWeight: FontWeight.w500,
                  ),
                ),
              ),
              if (!busy) const Icon(Icons.chevron_right, size: 20, color: ink2),
            ],
          ),
        ),
      ),
    );
  }
}
