import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:webview_flutter_android/webview_flutter_android.dart';

import 'bridge_seal.dart';
import 'connection_controls.dart';
import 'connection_recovery.dart';
import 'console_state.dart';
import 'l10n.dart';
import 'notices.dart';
import 'palette.dart';
import 'probe.dart';
import 'unsent_replies.dart';

class BrowserPage extends StatefulWidget {
  const BrowserPage({
    super.key,
    required this.port,
    required this.restart,
    required this.token,
    required this.notices,
    required this.endpoint,
    this.saved = const [],
    this.refusal,
    this.opened,
  });

  final int port;

  /// Where the replies that did not arrive wait, and the computer they belong to.
  final Notices notices;
  final String endpoint;

  /// The session of a tapped notification. The page opens it and clears this.
  final ValueNotifier<OpenTarget?>? opened;
  final Future<void> Function() restart;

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

class _BrowserPageState extends State<BrowserPage> with WidgetsBindingObserver {
  late final WebViewController _controller;
  late final ConsoleSession _session = ConsoleSession(
    token: widget.token,
    authenticate: _authenticate,
    refusal: widget.refusal,
    trusted: _showsConsole,
  )..addListener(_sessionChanged);
  static const _native = MethodChannel('remote_come_troll/native');
  final _seal = BridgeSeal();
  late final UnsentReplies _unsent = UnsentReplies(
    widget.notices,
    widget.endpoint,
    onPlaced: _placed,
  );
  bool _loading = true;
  String? _error;
  Color? _background;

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
      throw StateError(L10n.t('The console page is not loaded.'));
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

  /// The page reports its own colour later, and an empty page must not flash before that.
  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_background != null) return;
    unawaited(_controller.setBackgroundColor(Palette.of(context).ground));
  }

  @override
  void initState() {
    super.initState();
    _controller = WebViewController()
      ..setJavaScriptMode(JavaScriptMode.unrestricted)
      ..setVerticalScrollBarEnabled(false)
      ..setHorizontalScrollBarEnabled(false)
      ..addJavaScriptChannel(
        'PhoneBridge',
        onMessageReceived: (message) {
          final text = _seal.open(message.message);
          if (text == null) return;
          if (text == 'connection') {
            _showConnection();
          } else if (pageBackground(text) case final color?) {
            unawaited(_paint(color));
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
            unawaited(_deliverUnsent());
            unawaited(_installPhoneBridge());
          },
          onWebResourceError: (error) {
            if (!(error.isForMainFrame ?? true)) return;
            if (!mounted) return;
            setState(() {
              _loading = false;
              _error = L10n.t('Could not load the page.');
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
    WidgetsBinding.instance.addObserver(this);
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

  /// The strip behind the status bar takes the colour of the page below it.
  Future<void> _paint(Color color) async {
    if (!await _showsConsole() || !mounted) return;
    setState(() => _background = color);
    await _controller.setBackgroundColor(color);
  }

  Future<void> _installPhoneBridge() async {
    try {
      final current = Uri.tryParse(await _controller.currentUrl() ?? '');
      if (current == null || !_trusted(current)) return;
      await _controller.runJavaScript(
        'if (window.rcTrollSeal) window.rcTrollSeal(${jsonEncode(_seal.key)});',
      );
    } catch (_) {
      // The page still works without the bridge key.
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

  void _tapped() {
    unawaited(_openTapped());
    unawaited(_deliverUnsent());
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state != AppLifecycleState.resumed) return;
    unawaited(_session.resumed());
    unawaited(_deliverUnsent());
  }

  Future<void> _deliverUnsent() async {
    if (!_ready) return;
    try {
      await _unsent.deliver(_place);
    } on Exception catch (error) {
      // The phone keeps the text, and the next return to the app tries again. The
      // message of the error can hold the text, so only its type goes to the log.
      debugPrint('Could not move an unsent reply (${error.runtimeType}).');
    }
  }

  Future<bool?> _place(UnsentReply reply) async {
    if (!_ready || !await _showsConsole()) return false;
    final words = [reply.target.id, reply.target.host, reply.text];
    final answer = await _controller.runJavaScriptReturningResult(
      'window.rcTrollDraft '
      '? Number(window.rcTrollDraft(${words.map(jsonEncode).join(', ')})) : -1',
    );
    return answer == -1 ? null : answer == 1;
  }

  void _placed(UnsentReply reply) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          L10n.t(
            'Your reply to {title} was not confirmed. It is in the message box of that session.',
            {'title': reply.title},
          ),
        ),
      ),
    );
  }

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
        _error = L10n.t('Could not open the page.');
      });
    }
  }

  void _showConnection() => showConnectionSheet(
    context,
    saved: widget.saved,
    onAction: (action) => Navigator.of(context).pop(action),
  );

  @override
  void dispose() {
    widget.opened?.removeListener(_tapped);
    WidgetsBinding.instance.removeObserver(this);
    _unsent.close();
    _session
      ..removeListener(_sessionChanged)
      ..dispose();
    super.dispose();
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
    final covered = _error != null || blockingStates.contains(_session.state);
    final palette = Palette.of(context);
    final behind = covered ? palette.ground : _background ?? palette.ground;
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, result) async {
        if (didPop || await _pageGoesBack()) return;
        // The console is the root experience, so Back leaves the app from here.
        await _native.invokeMethod<void>('leave');
      },
      child: Scaffold(
        backgroundColor: behind,
        body: AnnotatedRegion(
          value: barsOn(behind),
          child: SafeArea(
            bottom: false,
            child: Stack(
              children: [
                WebViewWidget(controller: _controller),
                if (_loading)
                  Center(
                    child: SizedBox(
                      width: 18,
                      height: 18,
                      child: CircularProgressIndicator(
                        strokeWidth: 1.6,
                        color: palette.green,
                      ),
                    ),
                  ),
                if (_error != null)
                  Container(
                    color: palette.ground,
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
                          child: Text(L10n.t('Try again')),
                        ),
                        const SizedBox(height: 8),
                        TextButton(
                          onPressed: _showConnection,
                          child: Text(L10n.t('Connection options')),
                        ),
                      ],
                    ),
                  ),
                if (blockingStates.contains(_session.state))
                  BlockedConsole(
                    state: _session.state,
                    saved: widget.saved,
                    onRetry: () => unawaited(_session.retry()),
                    onAction: (action) => Navigator.of(context).pop(action),
                  ),
                ConnectionRecovery(
                  probe: () => readHealth(widget.port),
                  onHealth: _session.health,
                  restart: widget.restart,
                  reconnecting: L10n.t('Reconnecting'),
                  offline: L10n.t('Connection unavailable'),
                  retry: L10n.t('Try again'),
                  leave: L10n.t('Show options'),
                  onLeave: () => Navigator.of(context).pop('offline'),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
