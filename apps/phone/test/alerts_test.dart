import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:remote_come_troll_phone/alerts.dart';

SessionState session(
  String id,
  Kind kind, {
  String host = 'Local',
  String mark = 'one',
  String detail = '',
  String said = '',
}) => SessionState(
  id: id,
  host: host,
  title: 'Task $id',
  paneId: '%1',
  kind: kind,
  detail: detail,
  said: said,
  mark: mark,
);

void main() {
  late Alerts alerts;
  var time = DateTime(2030, 1, 1, 14, 5);
  setUp(() {
    time = DateTime(2030, 1, 1, 14, 5);
    alerts = Alerts(clock: () => time);
  });
  List<String> calls(List<SessionState> sessions, {bool watching = false}) => [
    for (final alert in alerts.read(sessions, watching: watching).alerts)
      '${alert.session.title}: ${alert.text}',
  ];

  test('a question, a failure and a finish each call once', () {
    expect(calls([session('a', Kind.working)]), isEmpty);
    expect(calls([session('a', Kind.needs, detail: 'permission')]), [
      'Task a: Asks for permission',
    ]);
    expect(calls([session('a', Kind.needs, detail: 'permission')]), isEmpty);
    expect(calls([session('a', Kind.failed, mark: 'two')]), ['Task a: Failed']);
    expect(calls([session('a', Kind.finished, mark: 'three')]), [
      'Task a: Finished',
    ]);
  });

  test('a finish shows the reply, and a locked phone only the state', () {
    final read = alerts.read([
      session('a', Kind.finished, said: 'The tests pass.'),
      session('b', Kind.failed, said: 'API Error: 529'),
      session('c', Kind.needs, detail: 'permission prompt'),
    ], watching: false).alerts;
    expect(
      [for (final alert in read) alert.text],
      ['The tests pass.', 'Failed: API Error: 529', 'Asks for permission'],
    );
    expect(
      [for (final alert in read) alert.state],
      ['Finished', 'Failed', 'Asks for permission'],
    );
  });

  test('a message from another agent that waits says so', () {
    expect(calls([session('a', Kind.needs, detail: 'message')]), [
      'Task a: A message from another agent waits for you',
    ]);
  });

  test('a second question calls again, even with no work seen between', () {
    calls([session('a', Kind.needs)]);
    expect(calls([session('a', Kind.needs, mark: 'two')]), [
      'Task a: Has a question',
    ]);
  });

  test('nothing calls while the person looks at the app, or later for it', () {
    expect(calls([session('a', Kind.finished)], watching: true), isEmpty);
    expect(calls([session('a', Kind.finished)]), isEmpty);
    expect(calls([session('a', Kind.finished, mark: 'two')]), hasLength(1));
  });

  test('a read session leaves the list of waiting ones', () {
    expect(
      alerts.read([
        session('a', Kind.finished),
        session('b', Kind.needs),
      ], watching: false).unread,
      {'Local/a', 'Local/b'},
    );
    expect(
      alerts.read([
        session('a', Kind.quiet),
        session('b', Kind.working),
      ], watching: false).unread,
      isEmpty,
    );
  });

  test('a computer that drops out and returns does not call again', () {
    calls([session('a', Kind.finished)]);
    calls([]);
    expect(calls([session('a', Kind.finished)]), isEmpty);
  });

  test('one id on two computers is two sessions', () {
    expect(
      calls([
        session('a', Kind.finished),
        session('a', Kind.finished, host: 'attic'),
      ]),
      hasLength(2),
    );
  });

  test('the permanent notification puts what needs you first', () {
    alerts.read([
      session('a', Kind.quiet),
      session('b', Kind.working),
    ], watching: false);
    final board = alerts.read([
      session('a', Kind.working),
      session('b', Kind.working),
      session('c', Kind.finished),
      session('d', Kind.needs),
      session('e', Kind.quiet),
    ], watching: false);
    expect(board.title, '1 needs you, 1 finished, 2 working');
    expect(board.lines, [
      'Task d: needs you',
      'Task c: finished',
      'Task a: working since 14:05',
      'Task b: working',
    ]);
    time = DateTime(2030, 1, 1, 14, 30);
    expect(alerts.read([session('a', Kind.working)], watching: false).lines, [
      'Task a: working since 14:05',
    ]);
    expect(
      alerts.read([session('a', Kind.quiet)], watching: false).title,
      'Nothing is running',
    );
  });

  test('a frame is read, and the frame of an older computer is refused', () {
    final rows = readSessions(
      jsonEncode({
        'sessions': [
          {
            'id': 'run',
            'host': 'Local',
            'title': 'Fix the lamp',
            'paneId': '%1',
            'kind': 'needs',
            'detail': 'permission',
            'mark': {'at': 90, 'position': null},
          },
          {'id': 'new', 'kind': 'a later state', 'mark': null},
        ],
        'serverTime': 1,
      }),
    )!;
    expect(rows.first.kind, Kind.needs);
    expect(rows.first.askedAt, 90);
    expect(rows.first.mark, isNotEmpty);
    expect(rows.last.kind, Kind.quiet);
    expect(readSessions('{"sessions":[],"selected":null}'), isNull);
    expect(readSessions('[]'), isNull);
  });
}
