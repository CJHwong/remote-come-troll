import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:webview_flutter_android/webview_flutter_android.dart';

import 'bridge_seal.dart';
import 'connection_recovery.dart';
import 'console_state.dart';
import 'notices.dart';
import 'palette.dart';
import 'probe.dart';

/// A saved computer the person can switch to from the console.
class SavedTarget {
  const SavedTarget(this.endpoint, this.label);

  final String endpoint;
  final String label;
}

class BrowserPage extends StatefulWidget {
  const BrowserPage({
    super.key,
    required this.port,
    required this.restart,
    required this.pairingUri,
    required this.token,
    this.saved = const [],
    this.refusal,
    this.opened,
  });

  final int port;

  /// The session of a tapped notification. The page opens it and clears this.
  final ValueNotifier<OpenTarget?>? opened;
  final Future<void> Function() restart;
  final String pairingUri;

  /// The stored device token for this computer. It is read on each use, so a
  /// token replaced by a new pairing is the one the page gets. Null before a
  /// device is enrolled; the page then shows its authorization message.
  final Future<String?> Function() token;

  /// Other saved computers. Each one is a native way out of a broken page.
  final List<SavedTarget> saved;

  /// The pipe's last refusal of this phone, read when the server stops answering.
  final Future<String?> Function()? refusal;

  @override
  State<BrowserPage> createState() => _BrowserPageState();
}

class _BrowserPageState extends State<BrowserPage> {
  late final WebViewController _controller;
  late final ConsoleSession _session = ConsoleSession(
    token: widget.token,
    authenticate: _authenticate,
    refusal: widget.refusal,
    trusted: _showsConsole,
  )..addListener(_sessionChanged);
  static const _native = MethodChannel('remote_come_troll/native');
  final _seal = BridgeSeal();
  bool _loading = true;
  String? _error;

  /// Whether the page has its functions. A tap that starts the app comes earlier.
  bool _ready = false;

  Uri get _origin =>
      Uri.http('127.0.0.1:${widget.port}', '/', {'view': 'phone'});

  /// The first load carries the token in the fragment, which never reaches
  /// the server. The page removes it before the first paint.
  Future<Uri> _page() async {
    String? token;
    try {
      token = await widget.token();
    } on Object {
      token = null;
    }
    return token == null
        ? _origin
        : _origin.replace(fragment: 'token=${Uri.encodeQueryComponent(token)}');
  }

  void _sessionChanged() {
    if (mounted) setState(() {});
  }

  Future<bool> _showsConsole() async {
    final current = Uri.tryParse(await _controller.currentUrl() ?? '');
    return current != null && _trusted(current);
  }

  /// Hand the token to the page's renewal function. Only the exact loopback
  /// origin of this console may receive it.
  Future<void> _authenticate(String token) async {
    final current = Uri.tryParse(await _controller.currentUrl() ?? '');
    if (current == null || !_trusted(current)) {
      throw StateError('The console page is not loaded.');
    }
    await _controller.runJavaScript(
      'window.rcTrollAuthenticate(${jsonEncode(token)});',
    );
  }

  /// Only the exact loopback origin this page serves may keep WebView
  /// privileges. Another port on 127.0.0.1 is a different application.
  bool _trusted(Uri uri) =>
      uri.scheme == 'http' &&
      uri.host == '127.0.0.1' &&
      uri.port == widget.port;

  /// The page owns an empty #phone-connection-slot in its sidebar footer. This
  /// script fills it with a chevron button. A tap posts to PhoneBridge, which
  /// opens the native connection sheet. An older page can put its slot in the
  /// top bar, so the footer is the host unless the slot is already inside it.
  static const _connectionTrigger = """
(() => {
  if (document.getElementById('phone-connection')) return;
  const slot = document.getElementById('phone-connection-slot');
  const footer = document.querySelector('.side-foot');
  const host = slot && footer && footer.contains(slot) ? slot : footer;
  if (!host) return;
  const button = document.createElement('button');
  button.type = 'button';
  button.id = 'phone-connection';
  button.setAttribute('aria-label', 'Connection options');
  button.title = 'Connection options';
  button.textContent = '›';
  button.style.display = 'inline-flex';
  button.style.alignItems = 'center';
  button.style.justifyContent = 'center';
  button.style.width = '30px';
  button.style.height = '30px';
  button.style.padding = '0';
  button.style.border = '0';
  button.style.borderRadius = '8px';
  button.style.background = 'transparent';
  button.style.color = 'inherit';
  button.style.fontFamily = 'inherit';
  button.style.fontSize = '18px';
  button.style.lineHeight = '1';
  button.style.cursor = 'pointer';
  button.style.flex = 'none';
  button.addEventListener('click', () => {
    if (window.rcTrollSay) window.rcTrollSay('connection');
    else if (window.PhoneBridge) window.PhoneBridge.postMessage('connection');
  });
  host.appendChild(button);
})();
""";

  @override
  void initState() {
    super.initState();
    _controller = WebViewController()
      ..setJavaScriptMode(JavaScriptMode.unrestricted)
      ..setBackgroundColor(ground)
      ..setVerticalScrollBarEnabled(false)
      ..setHorizontalScrollBarEnabled(false)
      ..addJavaScriptChannel(
        'PhoneBridge',
        onMessageReceived: (message) {
          final text = _seal.open(message.message);
          if (text == null) return;
          if (text == 'connection') {
            _showConnection();
          } else {
            unawaited(_session.message(text));
          }
        },
      )
      ..setNavigationDelegate(
        NavigationDelegate(
          onPageStarted: (_) {
            _seal.renew();
            _ready = false;
            if (!mounted) return;
            setState(() {
              _loading = true;
              _error = null;
            });
          },
          onPageFinished: (_) {
            if (!mounted) return;
            setState(() => _loading = false);
            _session.pageLoaded();
            _ready = true;
            unawaited(_lockZoom());
            unawaited(_openTapped());
            unawaited(_installConnectionTrigger());
          },
          onWebResourceError: (error) {
            if (!(error.isForMainFrame ?? true)) return;
            if (!mounted) return;
            setState(() {
              _loading = false;
              _error = 'Could not load the page.';
            });
          },
          onNavigationRequest: (request) {
            final uri = Uri.tryParse(request.url);
            if (uri == null) return NavigationDecision.prevent;
            if (_trusted(uri)) return NavigationDecision.navigate;
            // External links keep working outside the privileged page. Every
            // other scheme and every other loopback port stays blocked.
            if (uri.scheme == 'http' || uri.scheme == 'https') {
              unawaited(launchUrl(uri, mode: LaunchMode.externalApplication));
            }
            return NavigationDecision.prevent;
          },
        ),
      );
    final platform = _controller.platform;
    if (platform is AndroidWebViewController) {
      unawaited(platform.setOnShowFileSelector(_chooseImages));
    }
    widget.opened?.addListener(_tapped);
    unawaited(_open());
  }

  Future<List<String>> _chooseImages(FileSelectorParams request) async {
    if (request.mode == FileSelectorMode.save ||
        !request.acceptTypes.contains('image/*')) {
      return [];
    }
    final page = Uri.tryParse(await _controller.currentUrl() ?? '');
    if (!mounted ||
        page == null ||
        page.scheme != 'http' ||
        page.host != _origin.host ||
        page.port != _origin.port) {
      return [];
    }
    try {
      return await _native.invokeListMethod<String>(
            'chooseImages',
            request.mode == FileSelectorMode.openMultiple,
          ) ??
          [];
    } on PlatformException {
      return [];
    }
  }

  Future<void> _installConnectionTrigger() async {
    try {
      final current = Uri.tryParse(await _controller.currentUrl() ?? '');
      if (current == null || !_trusted(current)) return;
      await _controller.runJavaScript(
        'if (window.rcTrollSeal) window.rcTrollSeal(${jsonEncode(_seal.key)});',
      );
      await _controller.runJavaScript(_connectionTrigger);
    } catch (_) {
      // The page still works without the header control.
    }
  }

  Future<void> _openTapped() async {
    final target = widget.opened?.value;
    if (target == null || !_ready || !await _showsConsole()) return;
    widget.opened?.value = null;
    await _controller.runJavaScript(
      'if (window.rcTrollOpen) window.rcTrollOpen('
      '${jsonEncode(target.id)}, ${jsonEncode(target.host)});',
    );
  }

  void _tapped() => unawaited(_openTapped());

  Future<void> _lockZoom() async {
    try {
      await _controller.enableZoom(false);
      final platform = _controller.platform;
      if (platform is AndroidWebViewController) {
        await platform.setTextZoom(100);
        await _native.invokeMethod<void>('disableZoom');
      }
    } on Object {
      // The page viewport still blocks zoom when the platform call is unavailable.
    }
  }

  Future<void> _open() async {
    try {
      await _lockZoom();
      await _controller.loadRequest(await _page());
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = 'Could not open the page.';
      });
    }
  }

  void _showConnection() {
    final page = context;
    showModalBottomSheet<void>(
      context: context,
      backgroundColor: surface,
      showDragHandle: true,
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(18)),
      ),
      builder: (sheet) {
        Widget row({
          required String label,
          String? meta,
          Color? color,
          required VoidCallback onTap,
        }) {
          return InkWell(
            onTap: onTap,
            child: Container(
              padding: const EdgeInsets.symmetric(vertical: 15),
              decoration: const BoxDecoration(
                border: Border(top: BorderSide(color: line)),
              ),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      label,
                      style: TextStyle(fontSize: 15, color: color ?? ink),
                    ),
                  ),
                  Text(
                    meta ?? '›',
                    style: TextStyle(fontSize: 16, color: color ?? ink2),
                  ),
                ],
              ),
            ),
          );
        }

        void closeAnd(String action) {
          Navigator.of(sheet).pop();
          Navigator.of(page).pop(action);
        }

        return SafeArea(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(22, 0, 22, 14),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                const Text(
                  'Connection',
                  style: TextStyle(fontSize: 17, fontWeight: FontWeight.w600),
                ),
                const SizedBox(height: 10),
                Row(
                  children: [
                    Container(
                      width: 8,
                      height: 8,
                      decoration: const BoxDecoration(
                        color: green,
                        shape: BoxShape.circle,
                      ),
                    ),
                    const SizedBox(width: 9),
                    const Text('Connected', style: TextStyle(fontSize: 14)),
                    const SizedBox(width: 8),
                    const Text(
                      'through the relay',
                      style: TextStyle(fontSize: 12, color: ink2),
                    ),
                  ],
                ),
                const SizedBox(height: 12),
                row(label: 'Reconnect', onTap: () => closeAnd('reconnect')),
                row(label: 'Scan a new code', onTap: () => closeAnd('scan')),
                for (final target in widget.saved)
                  row(
                    label: 'Switch to ${target.label}',
                    onTap: () => closeAnd('switch:${target.endpoint}'),
                  ),
                row(
                  label: 'Copy pairing link',
                  onTap: () async {
                    await Clipboard.setData(
                      ClipboardData(text: widget.pairingUri),
                    );
                    if (!page.mounted) return;
                    Navigator.of(sheet).pop();
                    ScaffoldMessenger.of(page).showSnackBar(
                      const SnackBar(content: Text('Pairing link copied.')),
                    );
                  },
                ),
                row(
                  label: 'Remove this computer',
                  color: Theme.of(page).colorScheme.error,
                  onTap: () => closeAnd('disconnect'),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  @override
  void dispose() {
    widget.opened?.removeListener(_tapped);
    _session
      ..removeListener(_sessionChanged)
      ..dispose();
    super.dispose();
  }

  /// Native controls for a console the page cannot fix by itself. They do
  /// not depend on the page DOM, so they work whatever the WebView shows.
  Widget _blocked() {
    final (title, detail) = switch (_session.state) {
      ConsoleState.revoked => (
        'This phone is no longer authorized.',
        refusalMessage(ConsoleState.revoked),
      ),
      ConsoleState.repairRequired => (
        'Pair this phone again.',
        'This phone has no working token for this computer. Scan a new pairing code.',
      ),
      ConsoleState.incompatibleVersion => (
        'This app and the computer do not match.',
        'Update the app or the computer so both use the same version.',
      ),
      _ => (
        'The console session ended.',
        'Tap Reconnect to sign in again with this phone\'s token.',
      ),
    };
    final theme = Theme.of(context);
    return Container(
      color: ground.withValues(alpha: 0.96),
      alignment: Alignment.center,
      padding: const EdgeInsets.all(28),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(title, style: theme.textTheme.headlineSmall),
          const SizedBox(height: 10),
          Text(detail, style: theme.textTheme.bodyMedium),
          const SizedBox(height: 20),
          if (_session.state == ConsoleState.authExpired)
            FilledButton(
              onPressed: () => unawaited(_session.retry()),
              child: const Text('Reconnect'),
            )
          else
            FilledButton(
              onPressed: () => Navigator.of(context).pop('scan'),
              child: const Text('Scan a new code'),
            ),
          if (_session.state == ConsoleState.authExpired)
            OutlinedButton(
              onPressed: () => Navigator.of(context).pop('scan'),
              child: const Text('Scan a new code'),
            ),
          for (final target in widget.saved)
            OutlinedButton(
              onPressed: () =>
                  Navigator.of(context).pop('switch:${target.endpoint}'),
              child: Text('Return to ${target.label}'),
            ),
          TextButton(
            onPressed: () => Navigator.of(context).pop('reconnect'),
            child: const Text('Restart the connection'),
          ),
          TextButton(
            onPressed: () => Navigator.of(context).pop('disconnect'),
            child: const Text('Remove this computer'),
          ),
        ],
      ),
    );
  }

  /// The page knows what is open. An older page only has its history. A page that
  /// does not answer, such as a frozen one, must not hold the user here.
  Future<bool> _pageGoesBack() async {
    if (_error != null) return false;
    try {
      final step = await _controller
          .runJavaScriptReturningResult(
            'window.rcTrollBack ? Number(window.rcTrollBack()) : -1',
          )
          .timeout(const Duration(seconds: 1));
      if (step != -1) return step == 1;
      if (!await _controller.canGoBack()) return false;
      await _controller.goBack();
      return true;
    } catch (_) {
      return false;
    }
  }

  @override
  Widget build(BuildContext context) {
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, result) async {
        if (didPop || await _pageGoesBack()) return;
        // The console is the root experience, so Back leaves the app from here.
        await _native.invokeMethod<void>('leave');
      },
      child: Scaffold(
        backgroundColor: ground,
        body: SafeArea(
          bottom: false,
          child: Stack(
            children: [
              WebViewWidget(controller: _controller),
              if (_loading)
                const Center(
                  child: SizedBox(
                    width: 18,
                    height: 18,
                    child: CircularProgressIndicator(
                      strokeWidth: 1.6,
                      color: green,
                    ),
                  ),
                ),
              if (_error != null)
                Container(
                  color: ground,
                  alignment: Alignment.center,
                  padding: const EdgeInsets.all(28),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        _error!,
                        textAlign: TextAlign.center,
                        style: Theme.of(context).textTheme.bodyLarge,
                      ),
                      const SizedBox(height: 20),
                      OutlinedButton(
                        onPressed: () {
                          setState(() {
                            _error = null;
                            _loading = true;
                          });
                          unawaited(_open());
                        },
                        child: const Text('Try again'),
                      ),
                      const SizedBox(height: 8),
                      TextButton(
                        onPressed: _showConnection,
                        child: const Text('Connection options'),
                      ),
                    ],
                  ),
                ),
              if (blockingStates.contains(_session.state)) _blocked(),
              ConnectionRecovery(
                probe: () => readHealth(widget.port),
                onHealth: _session.health,
                restart: widget.restart,
                reconnecting: 'Reconnecting',
                offline: 'Connection unavailable',
                retry: 'Try again',
                leave: 'Show options',
                onLeave: () => Navigator.of(context).pop('offline'),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
