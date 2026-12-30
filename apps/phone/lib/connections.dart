import 'dart:convert';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'pairing.dart';
import 'l10n.dart';

/// The few storage calls the connection list needs. Tests pass a map, so a
/// second store over the same map is an app restart.
abstract class SecretStore {
  Future<String?> read(String key);
  Future<void> write(String key, String value);
  Future<void> delete(String key);
}

class SecureSecretStore implements SecretStore {
  const SecureSecretStore();

  static const _storage = FlutterSecureStorage();

  @override
  Future<String?> read(String key) => _storage.read(key: key);

  @override
  Future<void> write(String key, String value) =>
      _storage.write(key: key, value: value);

  @override
  Future<void> delete(String key) => _storage.delete(key: key);
}

/// One computer this phone has paired with, keyed by its endpoint id. The
/// ticket text can change with relays and addresses; the endpoint id cannot.
class SavedConnection {
  const SavedConnection({
    required this.endpoint,
    required this.pairing,
    required this.token,
    this.name,
  });

  final String endpoint;

  /// The way back to the computer. It never holds a spent pairing code.
  final Pairing pairing;
  final String token;

  /// The host name the computer reported after it accepted [token]. Older
  /// records have none.
  final String? name;

  /// The id prefix stays in the label, so two computers with the same name
  /// are still told apart.
  String get label {
    final short = endpoint.substring(0, 8);
    return name == null
        ? L10n.t('computer {short}', {'short': short})
        : '$name ($short)';
  }

  Map<String, Object> toJson() => {
    'uri': pairing.toStoredUri(),
    'token': token,
    'name': ?name,
  };

  static SavedConnection? fromJson(String endpoint, Object? value) {
    if (value is! Map || !_endpointPattern.hasMatch(endpoint)) return null;
    final uri = value['uri'];
    final token = value['token'];
    if (uri is! String || token is! String || token.isEmpty) return null;
    final pairing = Pairing.parse(uri);
    if (pairing == null) return null;
    return SavedConnection(
      endpoint: endpoint,
      pairing: pairing,
      token: token,
      name: hostLabel(value['name']),
    );
  }
}

/// A reported host name, made safe to show: no `.local` suffix, no control
/// characters, at most 64 characters. Anything else is no name at all.
String? hostLabel(Object? raw) {
  if (raw is! String) return null;
  var name = raw.trim();
  if (name.endsWith('.local')) {
    name = name.substring(0, name.length - '.local'.length);
  }
  if (name.isEmpty || name.length > 64) return null;
  if (name.contains(RegExp(r'[\x00-\x1f\x7f]'))) return null;
  return name;
}

final _endpointPattern = RegExp(r'^[0-9a-f]{64}$');

/// Every saved computer and the one the app opens on launch.
class Connections {
  const Connections({this.active, this.entries = const {}});

  final String? active;
  final Map<String, SavedConnection> entries;

  SavedConnection? get current => active == null ? null : entries[active];

  List<SavedConnection> others() =>
      entries.values.where((entry) => entry.endpoint != active).toList();

  String encode() => jsonEncode({
    'version': 1,
    'active': active,
    'entries': {
      for (final entry in entries.values) entry.endpoint: entry.toJson(),
    },
  });

  static Connections decode(String raw) {
    final Object? decoded = jsonDecode(raw);
    if (decoded is! Map || decoded['entries'] is! Map) {
      throw FormatException(L10n.t('The saved connections are malformed.'));
    }
    final entries = <String, SavedConnection>{};
    (decoded['entries'] as Map).forEach((key, value) {
      final entry = key is String ? SavedConnection.fromJson(key, value) : null;
      if (entry != null) entries[entry.endpoint] = entry;
    });
    final active = decoded['active'];
    return Connections(
      active: active is String && entries.containsKey(active) ? active : null,
      entries: entries,
    );
  }
}

/// Saved connections live in one storage key, so a pairing and its token are
/// committed together in one write, or not at all.
class ConnectionStore {
  ConnectionStore(this.storage, {required this.endpointOf});

  static const key = 'connections';
  static const legacyPairingKey = 'pairing';
  static const legacyTokenKey = 'device_token';
  static const stagedKey = 'connection_staged';

  final SecretStore storage;

  /// The endpoint id of a ticket, or null when the ticket does not parse.
  final Future<String?> Function(String ticket) endpointOf;

  Future<Connections> load() async {
    final raw = await storage.read(key);
    if (raw != null) return Connections.decode(raw);
    return _migrate();
  }

  /// Add or replace the entry for this computer and make it the active one.
  Future<Connections> commit(Connections current, SavedConnection entry) =>
      _save(
        Connections(
          active: entry.endpoint,
          entries: {...current.entries, entry.endpoint: entry},
        ),
      );

  /// Keep a token the computer just issued, before it is proven. The
  /// computer already replaced its record for this phone, so the old token
  /// may be dead. The saved entry stays until the new token is confirmed.
  Future<void> stage(String endpoint, String token) => storage.write(
    stagedKey,
    jsonEncode({'endpoint': endpoint, 'token': token}),
  );

  /// The staged token for [endpoint], or null.
  Future<String?> staged(String endpoint) async {
    final raw = await storage.read(stagedKey);
    if (raw == null) return null;
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map || decoded['endpoint'] != endpoint) return null;
    final token = decoded['token'];
    return token is String && token.isNotEmpty ? token : null;
  }

  Future<void> dropStaged() => storage.delete(stagedKey);

  Future<Connections> remove(Connections current, String endpoint) {
    final entries = {...current.entries}..remove(endpoint);
    final active = current.active == endpoint ? null : current.active;
    return _save(Connections(active: active, entries: entries));
  }

  Future<Connections> _save(Connections next) async {
    await storage.write(key, next.encode());
    return next;
  }

  /// Build the list from the two keys older versions wrote. Only a ticket that
  /// holds a token is a working pairing. A saved link for another ticket is a
  /// scan that never finished, and its code is spent. The old keys are removed
  /// only after the new record is written.
  Future<Connections> _migrate() async {
    final rawToken = await storage.read(legacyTokenKey);
    final rawPairing = await storage.read(legacyPairingKey);
    if (rawToken == null && rawPairing == null) return const Connections();
    final entry = await _legacyEntry(rawToken, rawPairing);
    final migrated = entry == null
        ? const Connections()
        : Connections(active: entry.endpoint, entries: {entry.endpoint: entry});
    await _save(migrated);
    await storage.delete(legacyPairingKey);
    await storage.delete(legacyTokenKey);
    return migrated;
  }

  Future<SavedConnection?> _legacyEntry(
    String? rawToken,
    String? rawPairing,
  ) async {
    final record = _legacyToken(rawToken);
    if (record == null) return null;
    final (ticket, token) = record;
    final endpoint = await endpointOf(ticket);
    if (endpoint == null) return null;
    final saved = rawPairing == null ? null : Pairing.parse(rawPairing);
    // The port is the phone's own loopback port. Older records kept it only
    // in the pairing link, so take it from there when one exists.
    final port = saved?.port ?? 8787;
    return SavedConnection(
      endpoint: endpoint,
      pairing: Pairing(ticket: ticket, port: port),
      token: token,
    );
  }

  static (String, String)? _legacyToken(String? raw) {
    if (raw == null || raw.isEmpty) return null;
    final Object? decoded;
    try {
      decoded = jsonDecode(raw);
    } on FormatException {
      return null;
    }
    if (decoded is! Map) return null;
    final ticket = decoded['ticket'];
    if (ticket is! String) return null;
    final token = DeviceToken.forTicket(raw, ticket);
    return token == null ? null : (ticket, token);
  }
}
