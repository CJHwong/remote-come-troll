import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'console_state.dart';
import 'l10n.dart';
import 'palette.dart';

/// A saved computer the person can switch to from the console.
class SavedTarget {
  const SavedTarget(this.endpoint, this.label);

  final String endpoint;
  final String label;
}

/// The ways to change the connection of an open console. [onAction] gets the name of
/// the chosen one after the sheet closes.
void showConnectionSheet(
  BuildContext page, {
  required List<SavedTarget> saved,
  required String pairingUri,
  required void Function(String action) onAction,
}) {
  showModalBottomSheet<void>(
    context: page,
    backgroundColor: surface,
    // The default height is half the screen, which hides the last rows of a long list
    // and of a phone on its side.
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: true,
    shape: const RoundedRectangleBorder(
      borderRadius: BorderRadius.vertical(top: Radius.circular(18)),
    ),
    builder: (sheet) {
      Widget row({
        required String label,
        String? meta,
        Color? color,
        required VoidCallback onTap,
      }) {
        return InkWell(
          onTap: onTap,
          child: Container(
            padding: const EdgeInsets.symmetric(vertical: 15),
            decoration: const BoxDecoration(
              border: Border(top: BorderSide(color: line)),
            ),
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    label,
                    style: TextStyle(fontSize: 15, color: color ?? ink),
                  ),
                ),
                Text(
                  meta ?? '›',
                  style: TextStyle(fontSize: 16, color: color ?? ink2),
                ),
              ],
            ),
          ),
        );
      }

      void closeAnd(String action) {
        Navigator.of(sheet).pop();
        onAction(action);
      }

      return SafeArea(
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(22, 0, 22, 14),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(
                L10n.t('Connection'),
                style: const TextStyle(
                  fontSize: 17,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: 10),
              Row(
                children: [
                  Container(
                    width: 8,
                    height: 8,
                    decoration: const BoxDecoration(
                      color: green,
                      shape: BoxShape.circle,
                    ),
                  ),
                  const SizedBox(width: 9),
                  Text(
                    L10n.t('Connected'),
                    style: const TextStyle(fontSize: 14),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    L10n.t('through the relay'),
                    style: const TextStyle(fontSize: 12, color: ink2),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              row(
                label: L10n.t('Reconnect'),
                onTap: () => closeAnd('reconnect'),
              ),
              row(
                label: L10n.t('Scan a new code'),
                onTap: () => closeAnd('scan'),
              ),
              for (final target in saved)
                row(
                  label: L10n.t('Switch to {label}', {'label': target.label}),
                  onTap: () => closeAnd('switch:${target.endpoint}'),
                ),
              row(
                label: L10n.t('Copy pairing link'),
                onTap: () async {
                  await Clipboard.setData(ClipboardData(text: pairingUri));
                  if (!page.mounted) return;
                  Navigator.of(sheet).pop();
                  ScaffoldMessenger.of(page).showSnackBar(
                    SnackBar(content: Text(L10n.t('Pairing link copied.'))),
                  );
                },
              ),
              row(
                label: L10n.t('Remove this computer'),
                color: Theme.of(page).colorScheme.error,
                onTap: () => closeAnd('disconnect'),
              ),
            ],
          ),
        ),
      );
    },
  );
}

/// Native controls for a console the page cannot fix by itself. They do
/// not depend on the page DOM, so they work whatever the WebView shows.
class BlockedConsole extends StatelessWidget {
  const BlockedConsole({
    super.key,
    required this.state,
    required this.saved,
    required this.onRetry,
    required this.onAction,
  });

  final ConsoleState state;
  final List<SavedTarget> saved;
  final VoidCallback onRetry;
  final void Function(String action) onAction;

  @override
  Widget build(BuildContext context) {
    final (title, detail) = switch (state) {
      ConsoleState.revoked => (
        L10n.t('This phone is no longer authorized.'),
        refusalMessage(ConsoleState.revoked),
      ),
      ConsoleState.repairRequired => (
        L10n.t('Pair this phone again.'),
        L10n.t(
          'This phone has no working token for this computer. Scan a new pairing code.',
        ),
      ),
      ConsoleState.incompatibleVersion => (
        L10n.t('This app and the computer do not match.'),
        L10n.t('Update the app or the computer so both use the same version.'),
      ),
      _ => (
        L10n.t('The console session ended.'),
        L10n.t("Tap Reconnect to sign in again with this phone's token."),
      ),
    };
    final theme = Theme.of(context);
    return Container(
      color: ground.withValues(alpha: 0.96),
      alignment: Alignment.center,
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(28),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(title, style: theme.textTheme.headlineSmall),
            const SizedBox(height: 10),
            Text(detail, style: theme.textTheme.bodyMedium),
            const SizedBox(height: 20),
            if (state == ConsoleState.authExpired)
              FilledButton(onPressed: onRetry, child: Text(L10n.t('Reconnect')))
            else
              FilledButton(
                onPressed: () => onAction('scan'),
                child: Text(L10n.t('Scan a new code')),
              ),
            if (state == ConsoleState.authExpired)
              OutlinedButton(
                onPressed: () => onAction('scan'),
                child: Text(L10n.t('Scan a new code')),
              ),
            for (final target in saved)
              OutlinedButton(
                onPressed: () => onAction('switch:${target.endpoint}'),
                child: Text(
                  L10n.t('Return to {label}', {'label': target.label}),
                ),
              ),
            TextButton(
              onPressed: () => onAction('reconnect'),
              child: Text(L10n.t('Restart the connection')),
            ),
            TextButton(
              onPressed: () => onAction('disconnect'),
              child: Text(L10n.t('Remove this computer')),
            ),
          ],
        ),
      ),
    );
  }
}
