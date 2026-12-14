import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:webview_flutter_android/webview_flutter_android.dart';

import 'palette.dart';
import 'probe.dart';
import 'connection_recovery.dart';

class BrowserPage extends StatefulWidget {
  const BrowserPage({
    super.key,
    required this.port,
    required this.restart,
    required this.pairingUri,
    this.token,
  });

  final int port;
  final Future<void> Function() restart;
  final String pairingUri;

  /// The device token exchanged once for an HttpOnly cookie. Null before a
  /// device is enrolled; the page then shows its authorization message.
  final String? token;

  @override
  State<BrowserPage> createState() => _BrowserPageState();
}

class _BrowserPageState extends State<BrowserPage> {
  late final WebViewController _controller;
  bool _loading = true;
  String? _error;

  Uri get _page {
    final page = Uri.http('127.0.0.1:${widget.port}', '/', {'view': 'phone'});
    final token = widget.token;
    return token == null
        ? page
        : page.replace(fragment: 'token=${Uri.encodeQueryComponent(token)}');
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
  button.addEventListener('click', () => { if (window.PhoneBridge) window.PhoneBridge.postMessage('connection'); });
  host.appendChild(button);
})();
""";

  @override
  void initState() {
    super.initState();
    _controller = WebViewController()
      ..setJavaScriptMode(JavaScriptMode.unrestricted)
      ..setBackgroundColor(cream)
      ..setVerticalScrollBarEnabled(false)
      ..setHorizontalScrollBarEnabled(false)
      ..addJavaScriptChannel(
        'PhoneBridge',
        onMessageReceived: (message) {
          if (message.message == 'connection') _showConnection();
        },
      )
      ..setNavigationDelegate(
        NavigationDelegate(
          onPageStarted: (_) {
            if (!mounted) return;
            setState(() {
              _loading = true;
              _error = null;
            });
          },
          onPageFinished: (_) {
            if (!mounted) return;
            setState(() => _loading = false);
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
        page.host != _page.host ||
        page.port != _page.port) {
      return [];
    }
    try {
      const channel = MethodChannel('remote_come_troll/native');
      return await channel.invokeListMethod<String>(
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
      await _controller.runJavaScript(_connectionTrigger);
    } catch (_) {
      // The page still works without the header control.
    }
  }

  Future<void> _open() async {
    try {
      await _controller.enableZoom(false);
      await _controller.loadRequest(_page);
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
                row(label: 'Scan a new code', onTap: () => closeAnd('scan')),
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
                  label: 'Disconnect',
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
  Widget build(BuildContext context) {
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, result) async {
        if (didPop) return;
        if (await _controller.canGoBack()) {
          await _controller.goBack();
          return;
        }
        // The console is the root experience. Back with no page history
        // leaves the app instead of showing a launcher behind it.
        await SystemNavigator.pop();
      },
      child: Scaffold(
        backgroundColor: cream,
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
                  color: cream,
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
                    ],
                  ),
                ),
              ConnectionRecovery(
                probe: () => probePage(widget.port),
                restart: widget.restart,
                reconnecting: 'Reconnecting…',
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
