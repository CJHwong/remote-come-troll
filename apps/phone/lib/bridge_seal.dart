import 'dart:math';

/// Tells the messages of the console page from those of a file it shows.
///
/// Android gives PhoneBridge to every frame, also to an HTML file with its
/// scripts on. The app gives a key to the main page only. Once the page answers
/// with it, a message without the key is dropped. An older page never answers,
/// and it cannot show such a file, so its messages stay as they are.
class BridgeSeal {
  String _key = _random();
  bool _sealed = false;

  String get key => _key;

  /// A new page starts without the key.
  void renew() {
    _key = _random();
    _sealed = false;
  }

  /// The message, or null when there is nothing to act on.
  String? open(String raw) {
    if (raw == 'seal:$_key') {
      _sealed = true;
      return null;
    }
    if (!_sealed) return raw;
    final mark = '$_key:';
    return raw.startsWith(mark) ? raw.substring(mark.length) : null;
  }

  static String _random() {
    final random = Random.secure();
    return List.generate(
      16,
      (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0'),
    ).join();
  }
}
