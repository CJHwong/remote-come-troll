import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/connection_controls.dart';
import 'package:remote_come_troll_phone/console_state.dart';

const _saved = [
  SavedTarget('a', 'Office (aaaaaaaa)'),
  SavedTarget('b', 'Studio (bbbbbbbb)'),
  SavedTarget('c', 'Attic (cccccccc)'),
];

void main() {
  // A phone on its side, the smallest height these controls get.
  void lieDown(WidgetTester tester) {
    tester.view
      ..physicalSize = const Size(844, 390)
      ..devicePixelRatio = 1;
    addTearDown(tester.view.reset);
  }

  testWidgets('every row of the connection sheet can be reached', (
    tester,
  ) async {
    lieDown(tester);
    String? chosen;
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (page) => TextButton(
            onPressed: () => showConnectionSheet(
              page,
              saved: _saved,
              pairingUri: '',
              onAction: (action) => chosen = action,
            ),
            child: const Text('open'),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Remove this computer'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove this computer'));
    await tester.pumpAndSettle();
    expect(chosen, 'disconnect');
    expect(find.text('Connection'), findsNothing);
  });

  testWidgets('every way out of a blocked console can be reached', (
    tester,
  ) async {
    lieDown(tester);
    String? chosen;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Stack(
            children: [
              BlockedConsole(
                state: ConsoleState.authExpired,
                saved: _saved,
                onRetry: () {},
                onAction: (action) => chosen = action,
              ),
            ],
          ),
        ),
      ),
    );
    await tester.ensureVisible(find.text('Remove this computer'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove this computer'));
    expect(chosen, 'disconnect');
  });
}
