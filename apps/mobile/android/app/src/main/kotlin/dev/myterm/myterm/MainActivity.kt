package dev.myterm.myterm

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.view.WindowManager
import androidx.biometric.BiometricPrompt
import io.flutter.embedding.android.FlutterFragmentActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

/**
 * Native side of `lib/src/native.dart`. FlutterFragmentActivity is required
 * for BiometricPrompt. The method channel runs on the main thread, which is
 * where BiometricPrompt must be shown.
 */
class MainActivity : FlutterFragmentActivity() {

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dev.myterm/native").setMethodCallHandler { call, result ->
            try {
                when (call.method) {
                    "hwGenerate" -> result.success(HardwareKeys.generate(call.argument<String>("alias")!!).toMap())

                    "hwList" -> result.success(HardwareKeys.list().map { it.toMap() })

                    "hwDelete" -> {
                        HardwareKeys.delete(call.argument<String>("alias")!!)
                        result.success(null)
                    }

                    "hwSign" -> {
                        val alias = call.argument<String>("alias")!!
                        val data = call.argument<ByteArray>("data")!!
                        val signature = HardwareKeys.signature(alias)
                        Biometric.authenticate(
                            this, "Sign in to server", "Hardware key $alias",
                            BiometricPrompt.CryptoObject(signature),
                        ) { ok, crypto ->
                            val s = crypto?.signature
                            if (!ok || s == null) {
                                result.success(ByteArray(0))
                            } else {
                                s.update(data)
                                result.success(s.sign()) // DER-encoded ECDSA signature
                            }
                        }
                    }

                    "approvalKeyInfo" -> result.success(ApprovalKey.info()?.toMap())

                    "approvalKeyCreate" -> result.success(ApprovalKey.create().toMap())

                    "approvalKeyDelete" -> {
                        ApprovalKey.delete()
                        result.success(null)
                    }

                    "approvalSign" -> {
                        val data = call.argument<ByteArray>("data")!!
                        val title = call.argument<String>("title") ?: "Approve scheduled job"
                        val subtitle = call.argument<String>("subtitle")
                        val signature = ApprovalKey.signature()
                        if (signature == null) {
                            result.error("invalidated", "The approval key no longer works (fingerprints changed). Make a new one, then trust it on the runner again.", null)
                        } else {
                            Biometric.authenticate(this, title, subtitle, BiometricPrompt.CryptoObject(signature)) { ok, crypto ->
                                val s = crypto?.signature
                                if (!ok || s == null) {
                                    result.success(ByteArray(0))
                                } else {
                                    s.update(data)
                                    result.success(s.sign())
                                }
                            }
                        }
                    }

                    "timeZone" -> result.success(java.util.TimeZone.getDefault().id)

                    "deviceWrap" -> {
                        val mk = call.argument<ByteArray>("mk")!!
                        Biometric.authenticate(
                            this, "Enable biometric unlock", "Protect your MyTerm vault",
                            BiometricPrompt.CryptoObject(DeviceKey.encryptCipher()),
                        ) { ok, crypto ->
                            val c = crypto?.cipher
                            if (!ok || c == null) result.success(null) else result.success(c.iv + c.doFinal(mk))
                            mk.fill(0)
                        }
                    }

                    "deviceUnwrap" -> {
                        val blob = call.argument<ByteArray>("wrapped")!!
                        Biometric.authenticate(
                            this, "Unlock MyTerm", null,
                            BiometricPrompt.CryptoObject(DeviceKey.decryptCipher(blob)),
                        ) { ok, crypto ->
                            val c = crypto?.cipher
                            if (!ok || c == null) result.success(null)
                            else result.success(c.doFinal(blob, DeviceKey.IV_LEN, blob.size - DeviceKey.IV_LEN))
                        }
                    }

                    "confirmUser" -> {
                        val title = call.argument<String>("title") ?: "Confirm"
                        Biometric.authenticate(this, title, null, null) { ok, _ -> result.success(ok) }
                    }

                    "setSecure" -> {
                        if (call.argument<Boolean>("secure") == true) {
                            window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
                        } else {
                            window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
                        }
                        result.success(null)
                    }

                    // Copies with a real label (Flutter's own copy is labelled
                    // "text label?"), so keyboards' clipboard history keeps it.
                    "copyText" -> {
                        val text = call.argument<String>("text") ?: ""
                        val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                        clipboard.setPrimaryClip(ClipData.newPlainText("MyTerm", text))
                        result.success(null)
                    }

                    // Opens an http(s) link from the terminal in the browser.
                    // Dart only sends http and https links the user confirmed.
                    "openUrl" -> {
                        val uri = android.net.Uri.parse(call.argument<String>("url") ?: "")
                        if (uri.scheme != "http" && uri.scheme != "https") {
                            result.success(false)
                        } else {
                            try {
                                val intent = android.content.Intent(android.content.Intent.ACTION_VIEW, uri)
                                    .addCategory(android.content.Intent.CATEGORY_BROWSABLE)
                                startActivity(intent)
                                result.success(true)
                            } catch (e: android.content.ActivityNotFoundException) {
                                result.success(false)
                            }
                        }
                    }

                    "deviceModel" -> {
                        val maker = android.os.Build.MANUFACTURER.replaceFirstChar { it.uppercase() }
                        val model = android.os.Build.MODEL
                        result.success(if (model.startsWith(maker, ignoreCase = true)) model else "$maker $model")
                    }

                    "keepAlive" -> {
                        SessionService.update(this, call.argument<Int>("sessions") ?: 0)
                        result.success(null)
                    }

                    else -> result.notImplemented()
                }
            } catch (e: Exception) {
                result.error("native", e.javaClass.simpleName + ": " + (e.message ?: ""), null)
            }
        }
    }
}
