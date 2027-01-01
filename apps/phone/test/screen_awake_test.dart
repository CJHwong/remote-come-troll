import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/screen_awake.dart';

void main() {
  testWidgets('the screen may sleep after a few minutes without a touch', (
    tester,
  ) async {
    final calls = <bool>[];
    await tester.pumpWidget(
      MaterialApp(
        home: ScreenAwake(
          keepOn: (on) async => calls.add(on),
          child: const Scaffold(body: Center(child: Text('console'))),
        ),
      ),
    );
    expect(calls, [true]);
    await tester.pump(const Duration(minutes: 4));
    await tester.tap(find.text('console'));
    await tester.pump(const Duration(minutes: 4));
    expect(calls, [true], reason: 'a touch starts the time again');
    await tester.pump(const Duration(minutes: 1));
    expect(calls, [true, false]);
    await tester.tap(find.text('console'));
    expect(calls, [true, false, true]);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('the app that comes back to the front keeps the screen on', (
    tester,
  ) async {
    final calls = <bool>[];
    await tester.pumpWidget(
      ScreenAwake(keepOn: (on) async => calls.add(on), child: const SizedBox()),
    );
    await tester.pump(const Duration(minutes: 5));
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.paused,
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    expect(calls, [true, false, true]);
    await tester.pumpWidget(const SizedBox());
  });
}
