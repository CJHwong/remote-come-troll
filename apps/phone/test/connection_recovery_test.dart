import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/connection_recovery.dart';
import 'package:remote_come_troll_phone/probe.dart';

const _up = Health(pid: 1, protocol: 1);

void main() {
  testWidgets('pauses in background and recovers without leaving the page', (
    tester,
  ) async {
    var online = false;
    var probes = 0;
    var restarts = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: ConnectionRecovery(
            probe: () async {
              probes++;
              return online ? _up : null;
            },
            restart: () async {
              restarts++;
            },
            reconnecting: 'Reconnecting',
            offline: 'Offline',
            retry: 'Retry',
            leave: 'Leave',
          ),
        ),
      ),
    );
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    final pausedCount = probes;
    await tester.pump(const Duration(minutes: 2));
    expect(probes, pausedCount);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    for (var i = 0; i < 15; i++) {
      await tester.pump(const Duration(seconds: 20));
    }
    expect(find.text('Retry'), findsOneWidget);
    final before = restarts;
    online = true;
    await tester.tap(find.text('Retry'));
    await tester.pump(Duration.zero);
    await tester.pump(Duration.zero);
    expect(find.text('Offline'), findsNothing);
    expect(restarts, before);
    await tester.pumpWidget(const SizedBox());
  });
  testWidgets('a computer that wakes up late clears the offline note', (
    tester,
  ) async {
    var online = false;
    var restarts = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: ConnectionRecovery(
            probe: () async => online ? _up : null,
            restart: () async {
              restarts++;
            },
            reconnecting: 'Reconnecting',
            offline: 'Offline',
            retry: 'Retry',
            leave: 'Leave',
          ),
        ),
      ),
    );
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    for (var i = 0; i < 20; i++) {
      await tester.pump(const Duration(seconds: 30));
    }
    expect(find.text('Offline'), findsOneWidget);
    // A forward that failed to start stays dead until somebody starts it again.
    final before = restarts;
    for (var i = 0; i < 4; i++) {
      await tester.pump(const Duration(seconds: 30));
    }
    expect(restarts, before + 1);
    online = true;
    await tester.pump(const Duration(seconds: 30));
    await tester.pump(Duration.zero);
    expect(find.text('Offline'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });
  testWidgets('ignores a late background miss and checks on resume', (
    tester,
  ) async {
    final pending = Completer<bool>();
    var calls = 0;
    var restarts = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: ConnectionRecovery(
            probe: () async =>
                ++calls == 1 ? (await pending.future ? _up : null) : _up,
            restart: () async {
              restarts++;
            },
            reconnecting: 'Reconnecting',
            offline: 'Offline',
            retry: 'Retry',
            leave: 'Leave',
          ),
        ),
      ),
    );
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump(const Duration(seconds: 15));
    expect(calls, 1);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump(Duration.zero);
    expect(calls, 1);
    pending.complete(false);
    await tester.pump(Duration.zero);
    await tester.pump(Duration.zero);
    expect(calls, 2);
    expect(restarts, 0);
    expect(find.text('Reconnecting'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });
}
