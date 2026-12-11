import 'package:flutter/material.dart';

import 'enrollment.dart';
import 'pairing.dart';

class EnrollmentPage extends StatefulWidget {
  const EnrollmentPage({
    super.key,
    required this.invite,
    required this.deviceKey,
  });
  final EnrollmentInvitation invite;
  final Future<String> Function() deviceKey;

  @override
  State<EnrollmentPage> createState() => _EnrollmentPageState();
}

class _EnrollmentPageState extends State<EnrollmentPage> {
  late final EnrollmentClient _client = EnrollmentClient(widget.invite);
  String? _fingerprint;
  Object? _error;

  @override
  void initState() {
    super.initState();
    _enroll();
  }

  Future<void> _enroll() async {
    try {
      final key = await widget.deviceKey();
      if (!mounted) return;
      final pairing = await _client.enroll(key, (value) {
        if (mounted) setState(() => _fingerprint = value);
      });
      if (mounted && ModalRoute.of(context)?.isCurrent == true) {
        Navigator.of(context).pop<Pairing>(pairing);
      }
    } on Object catch (error) {
      if (mounted) setState(() => _error = error);
    }
  }

  @override
  void dispose() {
    _client.close();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final error = _error;
    final status = error is EnrollmentError ? error.status : null;
    final message = switch (status) {
      403 || 409 || 410 =>
        'This invitation expired or was declined. Open a new invitation on the computer.',
      _ when error != null =>
        'Could not verify the computer or reach it. Join its local network and scan a fresh code.',
      _ when _fingerprint != null =>
        'Compare this fingerprint with the one on the computer, then approve this phone there.',
      _ => 'Contacting the computer…',
    };
    return Scaffold(
      appBar: AppBar(title: Text('Pair this phone')),
      body: SafeArea(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(message),
              if (_fingerprint != null && error == null) ...[
                const SizedBox(height: 16),
                SelectableText(
                  _fingerprint!,
                  style: Theme.of(context).textTheme.headlineSmall,
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
