import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/l10n.dart';

void main() {
  tearDown(() => L10n.configure(const Locale('en')));

  test('a Taiwan Traditional Chinese device gets the localized name', () {
    L10n.configure(const Locale('zh', 'TW'));
    expect(L10n.t('Remote Come Troll'), '遠端來戳');
    expect(L10n.t('{count} need you', {'count': '2'}), '2 項需要你');
    expect(L10n.language, 'zh-TW');
  });

  test('a Hong Kong Traditional Chinese device also gets zh-TW', () {
    L10n.configure(const Locale('zh', 'HK'));
    expect(L10n.t('Remote Come Troll'), '遠端來戳');
  });

  test('English and Simplified Chinese stay on English', () {
    L10n.configure(const Locale('en', 'US'));
    expect(L10n.t('Remote Come Troll'), 'Remote Come Troll');
    L10n.configure(const Locale('zh', 'CN'));
    expect(L10n.language, 'en');
  });
}
