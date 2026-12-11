import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';
import 'package:webview_flutter/webview_flutter.dart';

import 'palette.dart';
import 'probe.dart';
import 'connection_recovery.dart';

class BrowserPage extends StatefulWidget {
  const BrowserPage({
    super.key,
    required this.port,
    required this.restart,
  });

  final int port;
  final Future<void> Function() restart;

  @override
  State<BrowserPage> createState() => _BrowserPageState();
}

class _BrowserPageState extends State<BrowserPage> {
  late final WebViewController _controller;
  bool _loading = true;
  String? _error;

  Uri get _page => Uri.http('127.0.0.1:${widget.port}', '/', {'view': 'phone'});

  @override
  void initState() {
    super.initState();
    _controller = WebViewController()
      ..setJavaScriptMode(JavaScriptMode.unrestricted)
      ..setBackgroundColor(cream)
      ..setVerticalScrollBarEnabled(false)
      ..setHorizontalScrollBarEnabled(false)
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
            if (uri.host == '127.0.0.1' || uri.host == 'localhost') {
              return NavigationDecision.navigate;
            }
            if (uri.scheme == 'http' || uri.scheme == 'https') {
              unawaited(launchUrl(uri, mode: LaunchMode.externalApplication));
            }
            return NavigationDecision.prevent;
          },
        ),
      );
    unawaited(_open());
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
