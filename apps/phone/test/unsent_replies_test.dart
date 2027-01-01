import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/notices.dart';
import 'package:remote_come_troll_phone/unsent_replies.dart';

import 'support.dart';

UnsentReply reply(String request, {String id = 'run', String host = 'Local'}) =>
    UnsentReply(
      request: request,
      target: OpenTarget(id, host),
      title: 'Fix the lamp',
      text: 'text of $request',
    );

void main() {
  late FakeNotices notices;
  late List<String> shown;
  late UnsentReplies replies;

  setUp(() {
    shown = [];
    notices = FakeNotices()
      ..kept['desk'] = [reply('one'), reply('two', host: 'server')]
      ..kept['other'] = [reply('three')];
    replies = UnsentReplies(
      notices,
      'desk',
      onPlaced: (reply) => shown.add(reply.request),
    );
  });

  testWidgets('each reply goes to its own session, then leaves the phone', (
    tester,
  ) async {
    final placed = <String>[];
    await replies.deliver((reply) async {
      placed.add('${reply.target.host}/${reply.target.id}: ${reply.text}');
      return true;
    });
    expect(placed, ['Local/run: text of one', 'server/run: text of two']);
    expect(shown, ['one', 'two']);
    expect(notices.kept['desk'], isEmpty);
    expect(notices.kept['other'], hasLength(1), reason: 'another computer');
  });

  testWidgets('a page that is not ready gets the reply a little later', (
    tester,
  ) async {
    var calls = 0;
    final done = replies.deliver((_) async => ++calls > 2);
    await tester.pump();
    expect(notices.kept['desk'], hasLength(2));
    await tester.pump(const Duration(seconds: 1));
    await done;
    expect(notices.kept['desk'], isEmpty);
  });

  testWidgets('a session that is not listed keeps its reply on the phone', (
    tester,
  ) async {
    final done = replies.deliver((reply) async => reply.request == 'two');
    await tester.pump(const Duration(seconds: 1));
    for (var i = 0; i < 30; i++) {
      await tester.pump(const Duration(seconds: 1));
    }
    await done;
    expect(notices.kept['desk']!.single.request, 'one');
    expect(shown, ['two']);
  });

  testWidgets('an older page keeps every reply on the phone', (tester) async {
    var calls = 0;
    await replies.deliver((_) async {
      calls++;
      return null;
    });
    expect(calls, 1);
    expect(notices.kept['desk'], hasLength(2));
  });

  testWidgets('two calls at once place a reply once', (tester) async {
    final placed = <String>[];
    Future<bool?> place(UnsentReply reply) async {
      await Future<void>.delayed(const Duration(milliseconds: 10));
      placed.add(reply.request);
      return true;
    }

    final both = Future.wait([replies.deliver(place), replies.deliver(place)]);
    await tester.pump(const Duration(milliseconds: 10));
    await tester.pump(const Duration(milliseconds: 10));
    await both;
    expect(placed, ['one', 'two']);
  });

  testWidgets('a closed console stops trying', (tester) async {
    var calls = 0;
    final done = replies.deliver((_) async {
      calls++;
      return false;
    });
    await tester.pump();
    replies.close();
    await tester.pump(const Duration(seconds: 1));
    await done;
    expect(calls, 2);
  });
}
