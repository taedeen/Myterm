import 'dart:io' show Platform, Process;

import 'package:flutter/services.dart';
import 'package:local_auth/local_auth.dart';

import 'rust/api.dart' show osProtect, osUnprotect;

/// A hardware-backed SSH key created in the Android Keystore.
class HardwareKey {
  HardwareKey({required this.alias, required this.publicSec1, required this.protection});

  final String alias;
  final Uint8List publicSec1;

  /// "StrongBox", "TEE" or "Software" (from Keystore KeyInfo).
  final String protection;

  static HardwareKey fromMap(Map<dynamic, dynamic> m) => HardwareKey(
        alias: m['alias'] as String,
        publicSec1: m['publicSec1'] as Uint8List,
        protection: m['protection'] as String,
      );
}

/// Platform features.
///
/// Android: Kotlin (MainActivity.kt) for Keystore keys, biometric prompts,
/// FLAG_SECURE and the session keep-alive service.
/// Windows: Windows Hello (local_auth) for confirmations, and DPAPI (Rust,
/// crates/ffi/src/dpapi.rs) to keep the vault key for Hello unlock. Hardware
/// SSH keys aren't available on Windows yet.
class Native {
  static const _ch = MethodChannel('dev.myterm/native');
  static final _auth = LocalAuthentication();

  static bool get _android => Platform.isAndroid;

  /// Screenshot runs in CI (integration_test/screenshots_test.dart): no
  /// biometric or Windows Hello prompts, which a CI machine can't answer.
  static bool skipPlatformAuth = false;

  /// Hardware-bound SSH keys (Android Keystore). Not on Windows yet.
  static bool get hardwareKeysSupported => _android;

  /// What the biometric unlock is called here.
  static String get unlockName => Platform.isWindows ? 'Windows Hello' : 'biometrics';

  /// Windows Hello (face, fingerprint or PIN). False if cancelled or not set up.
  static Future<bool> _hello(String reason) async {
    try {
      return await _auth.authenticate(localizedReason: reason);
    } catch (_) {
      return false;
    }
  }

  /// Creates a P-256 signing key in StrongBox (falls back to TEE).
  static Future<HardwareKey> generateHardwareKey(String alias) async {
    if (!_android) throw UnsupportedError("Hardware keys aren't available on Windows yet.");
    return HardwareKey.fromMap(await _ch.invokeMethod('hwGenerate', {'alias': alias}));
  }

  static Future<List<HardwareKey>> listHardwareKeys() async {
    if (!_android) return [];
    final list = await _ch.invokeListMethod<Map<dynamic, dynamic>>('hwList') ?? [];
    return list.map(HardwareKey.fromMap).toList();
  }

  static Future<void> deleteHardwareKey(String alias) async {
    if (_android) await _ch.invokeMethod('hwDelete', {'alias': alias});
  }

  /// Shows the biometric prompt and returns a DER ECDSA signature,
  /// or an empty list if the user cancelled.
  static Future<Uint8List> signWithHardwareKey(String alias, Uint8List data) async {
    if (!_android) return Uint8List(0);
    try {
      return await _ch.invokeMethod<Uint8List>('hwSign', {'alias': alias, 'data': data}) ?? Uint8List(0);
    } on PlatformException {
      return Uint8List(0);
    }
  }

  // ------------------------------------------------- job approval key

  /// Approving scheduled jobs needs the Android Keystore (not on Windows yet).
  static bool get approvalSupported => _android;

  /// This phone's job approval key, or null if it has none yet.
  static Future<HardwareKey?> approvalKey() async {
    if (!_android) return null;
    final m = await _ch.invokeMethod<Map<dynamic, dynamic>>('approvalKeyInfo');
    return m == null ? null : HardwareKey.fromMap(m);
  }

  static Future<HardwareKey> createApprovalKey() async {
    if (!_android) throw UnsupportedError("Approving jobs isn't available on Windows yet.");
    return HardwareKey.fromMap(await _ch.invokeMethod('approvalKeyCreate'));
  }

  static Future<void> deleteApprovalKey() async {
    if (_android) await _ch.invokeMethod('approvalKeyDelete');
  }

  /// Fingerprint prompt, then a DER ECDSA signature by the approval key;
  /// empty if cancelled. Throws [ApprovalKeyInvalidated] when the key no
  /// longer works (fingerprints were changed).
  static Future<Uint8List> signApproval(Uint8List data, {required String title, String? subtitle}) async {
    if (!_android) return Uint8List(0);
    try {
      return await _ch.invokeMethod<Uint8List>('approvalSign', {'data': data, 'title': title, 'subtitle': subtitle}) ?? Uint8List(0);
    } on PlatformException catch (e) {
      if (e.code == 'invalidated') throw ApprovalKeyInvalidated(e.message ?? 'The approval key no longer works.');
      return Uint8List(0);
    }
  }

  /// The phone's time zone (IANA name, e.g. Europe/London); null on Windows.
  static Future<String?> timeZone() async {
    if (!_android) return null;
    try {
      return await _ch.invokeMethod<String>('timeZone');
    } on PlatformException {
      return null;
    }
  }

  /// Wraps the vault master key with a Keystore AES key (biometric prompt).
  static Future<Uint8List?> deviceWrap(Uint8List masterKey) async {
    if (skipPlatformAuth) return null;
    if (Platform.isWindows) {
      if (!await _hello('Turn on Windows Hello unlock for MyTerm')) return null;
      return osProtect(data: masterKey);
    }
    return _ch.invokeMethod<Uint8List>('deviceWrap', {'mk': masterKey});
  }

  /// Unwraps the master key after the biometric prompt. Null if cancelled.
  static Future<Uint8List?> deviceUnwrap(Uint8List wrapped) async {
    if (skipPlatformAuth) return null;
    if (Platform.isWindows) {
      if (!await _hello('Unlock MyTerm')) return null;
      try {
        return await osUnprotect(data: wrapped);
      } catch (_) {
        return null;
      }
    }
    try {
      return await _ch.invokeMethod<Uint8List>('deviceUnwrap', {'wrapped': wrapped});
    } on PlatformException {
      return null;
    }
  }

  /// Biometric or device-PIN confirmation without a key (Type password).
  static Future<bool> confirmUser(String title) async {
    if (skipPlatformAuth) return true;
    if (Platform.isWindows) return _hello(title);
    return await _ch.invokeMethod<bool>('confirmUser', {'title': title}) ?? false;
  }

  /// Puts text on the clipboard. On Android this goes through the native
  /// ClipboardManager with a "MyTerm" label: Gboard didn't add copies made with
  /// Flutter's Clipboard.setData to its clipboard history.
  static Future<void> copyText(String text) async {
    if (_android) {
      try {
        await _ch.invokeMethod('copyText', {'text': text});
        return;
      } on PlatformException {
        // Fall back to Flutter's copy below.
      }
    }
    await Clipboard.setData(ClipboardData(text: text));
  }

  /// Opens an http or https [url] in the default browser. Anything else is
  /// refused. Returns false if nothing could open it.
  static Future<bool> openUrl(String url) async {
    final uri = Uri.tryParse(url);
    if (uri == null || !(uri.isScheme('http') || uri.isScheme('https')) || uri.host.isEmpty) return false;
    final text = uri.toString();
    try {
      if (_android) return await _ch.invokeMethod<bool>('openUrl', {'url': text}) ?? false;
      if (Platform.isWindows) {
        // No shell: the URL is one argument to the handler, never parsed as a command.
        final r = await Process.run('rundll32', ['url.dll,FileProtocolHandler', text]);
        return r.exitCode == 0;
      }
      if (Platform.isLinux) return (await Process.run('xdg-open', [text])).exitCode == 0;
      if (Platform.isMacOS) return (await Process.run('open', [text])).exitCode == 0;
    } catch (_) {}
    return false;
  }

  /// FLAG_SECURE: blocks screenshots and screen recording of vault screens.
  static Future<void> setSecureWindow(bool secure) async {
    if (_android) await _ch.invokeMethod('setSecure', {'secure': secure});
  }

  /// Foreground service that keeps SSH sessions alive in the background.
  /// A name for this device in the sync device list, e.g. "Google Pixel 8"
  /// or the Windows computer name.
  static Future<String> deviceModel() async {
    if (_android) {
      try {
        return await _ch.invokeMethod<String>('deviceModel') ?? 'Android device';
      } catch (_) {
        return 'Android device';
      }
    }
    return Platform.localHostname;
  }

  static Future<void> keepAlive(int sessions) async {
    // Desktop apps keep running in the background anyway.
    if (_android) await _ch.invokeMethod('keepAlive', {'sessions': sessions});
  }
}

/// Overwrites a byte list in place (best effort; Dart may have copies).
/// Lists from platform channels can be read-only views; those are skipped
/// rather than throwing.
void wipe(Uint8List? bytes) {
  if (bytes == null) return;
  try {
    bytes.fillRange(0, bytes.length, 0);
  } on UnsupportedError {
    // Unmodifiable view: nothing we can overwrite from Dart.
  }
}

class ApprovalKeyInvalidated implements Exception {
  ApprovalKeyInvalidated(this.message);
  final String message;
  @override
  String toString() => message;
}
