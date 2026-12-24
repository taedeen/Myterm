package dev.myterm.myterm

import android.security.keystore.KeyPermanentlyInvalidatedException
import java.security.Signature

/**
 * The job approval key: one ECDSA P-256 key per phone, in StrongBox or the
 * TEE, behind a fingerprint (or the screen lock) for every signature. It
 * signs only job approvals, under its own Keystore name, so it never shows
 * among the SSH keys and SSH signing can't reach it. Runners trust it only
 * after `myterm runner trust` pins its public key.
 */
object ApprovalKey {
    private const val NAME = "myterm-approval-key"

    fun info(): HardwareKeys.Info? = HardwareKeys.infoNamed(NAME, "approval")

    fun create(): HardwareKeys.Info = HardwareKeys.generateNamed(NAME, "approval")

    fun delete() = HardwareKeys.deleteNamed(NAME)

    /** Null when the key was invalidated (biometrics changed): make a new one. */
    fun signature(): Signature? = try {
        HardwareKeys.signatureNamed(NAME)
    } catch (e: KeyPermanentlyInvalidatedException) {
        null
    }
}
