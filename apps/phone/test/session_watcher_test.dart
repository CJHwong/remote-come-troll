import 'dart:convert';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/alerts.dart';
import 'package:remote_come_troll_phone/notices.dart';
import 'package:remote_come_troll_phone/session_feed.dart';
import 'package:remote_come_troll_phone/session_watcher.dart';

class FakeNotices implements Notices {
  final List<String> log = [];
  bool permitted = true;
  OpenTarget? tapped;
  void Function()? onOpened;

  @override
  void listen({
    required void Function() onOpened,
    required void Function(Reply reply) onReply,
    required void Function() onPoke,
  }) => this.onOpened = onOpened;

  @override
  Future<bool> allowed() async => permitted;

  @override
  Future<void> live(String title, List<String> lines, String computer) async =>
      log.add('live $title');

  @override
  Future<void> alert(Alert alert, String computer) async =>
      log.add('alert ${alert.session.title}, ${alert.text}');

  @override
  Future<void> keep(Set<String> unread) async => log.add('keep $unread');

  @override
  Future<void> replied(Reply reply, String? problem) async {}

  @override
  Future<OpenTarget?> takeOpened() async {
    final target = tapped;
    tapped = null;
    return target;
  }

  @override
  Future<void> awake() async => log.add('awake');

  @override
  Future<void> note(String line) async {}

  @override
  Future<void> stop() async => log.add('stop');
}

String frame(String kind) => jsonEncode({
  'sessions': [
    {
      'id': 'run',
      'host': 'Local',
      'title': 'Fix the lamp',
      'paneId': '%1',
      'kind': kind,
      'detail': '',
      'mark': kind == 'finished' ? {'at': 1} : null,
    },
  ],
  'serverTime': 1,
});

void main() {
  late FakeNotices notices;
  late SessionWatcher watcher;

  // The feed never gets a token here, so it opens no socket. Frames come from the tests.
  Future<void> begin(WidgetTester tester) async {
    watcher = SessionWatcher(
      port: 1,
      token: () async => null,
      computer: 'desk',
      restart: () async {},
      notices: notices,
    );
    await watcher.start();
    await tester.pump();
    notices.log.clear();
  }

  setUp(() => notices = FakeNotices());

  void leave(WidgetTester tester) {
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.paused,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
  }

  void comeBack(WidgetTester tester) {
    for (final state in [
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
  }

  testWidgets('a finish calls behind other apps, and goes when it is read', (
    tester,
  ) async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await begin(tester);
    leave(tester);
    watcher.read(frame('working'));
    await tester.pump();
    watcher.read(frame('finished'));
    await tester.pump();
    watcher.read(frame('quiet'));
    await tester.pump();
    expect(notices.log, [
      'keep {}',
      'live 1 working',
      'keep {Local/run}',
      'alert Fix the lamp, Finished',
      'live 1 finished',
      'keep {}',
      'live Nothing is running',
    ]);
    comeBack(tester);
    await watcher.close();
    expect(notices.log.last, 'stop');
  });

  testWidgets('what waited before the app started does not call', (
    tester,
  ) async {
    await begin(tester);
    leave(tester);
    watcher.read(frame('finished'));
    await tester.pump();
    expect(notices.log, ['keep {Local/run}', 'live 1 finished']);
    comeBack(tester);
    await watcher.close();
  });

  testWidgets('a finish does not call while the app is in front', (
    tester,
  ) async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await begin(tester);
    watcher.read(frame('finished'));
    await tester.pump();
    expect(notices.log, ['keep {Local/run}', 'live 1 finished']);
    await watcher.close();
  });

  testWidgets('a lost computer shows after the third failure only', (
    tester,
  ) async {
    await begin(tester);
    watcher.link(Link.up);
    watcher.link(Link.down);
    watcher.link(Link.down);
    await tester.pump();
    expect(notices.log, ['awake']);
    watcher.link(Link.down);
    await tester.pump();
    expect(notices.log.last, 'live Not connected');
    await watcher.close();
  });

  testWidgets('without permission nothing runs', (tester) async {
    notices.permitted = false;
    watcher = SessionWatcher(
      port: 1,
      token: () async => null,
      computer: 'desk',
      restart: () async {},
      notices: notices,
    );
    await watcher.start();
    await tester.pump();
    expect(notices.log, isEmpty);
    await watcher.close();
  });

  testWidgets(
    'a tap names the session to open, also one that started the app',
    (tester) async {
      notices.tapped = const OpenTarget('run', 'Local');
      await begin(tester);
      expect(watcher.opened.value?.id, 'run');
      notices.tapped = const OpenTarget('next', 'Local');
      notices.onOpened!();
      await tester.pump();
      expect(watcher.opened.value?.id, 'next');
      await watcher.close();
    },
  );
}
