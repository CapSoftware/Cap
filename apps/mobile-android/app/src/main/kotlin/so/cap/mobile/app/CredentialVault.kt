package so.cap.mobile.app

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.ProviderException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import so.cap.kit.ApiKeyValidator
import so.cap.kit.CapEnvironment
import so.cap.kit.CapId
import so.cap.kit.CredentialSnapshot

class CredentialStore(
    private val file: File,
    private val origin: String,
    private val key: (fresh: Boolean) -> SecretKey,
) {
    @Serializable private class Payload(val apiKey: String, val userId: String, val origin: String)

    fun load(): CredentialSnapshot? {
        val payload =
            try {
                val sealed = file.readBytes()
                if (sealed.size <= NONCE_BYTES) return null
                val cipher = Cipher.getInstance(TRANSFORMATION)
                val nonce = GCMParameterSpec(TAG_BITS, sealed, 0, NONCE_BYTES)
                cipher.init(Cipher.DECRYPT_MODE, key(false), nonce)
                val opened = cipher.doFinal(sealed, NONCE_BYTES, sealed.size - NONCE_BYTES)
                Json.decodeFromString<Payload>(opened.decodeToString())
            } catch (_: IOException) {
                return null
            } catch (_: GeneralSecurityException) {
                return null
            } catch (_: ProviderException) {
                return null
            } catch (_: IllegalArgumentException) {
                return null
            }
        if (
            payload.origin != origin ||
                !ApiKeyValidator.isPlausible(payload.apiKey) ||
                CapId.parse(payload.userId) == null
        ) {
            return null
        }
        return CredentialSnapshot(payload.apiKey, payload.userId)
    }

    fun save(credentials: CredentialSnapshot) {
        val payload = Payload(credentials.apiKey, credentials.userId, origin)
        val plain = Json.encodeToString(payload).encodeToByteArray()
        val sealed =
            try {
                try {
                    seal(plain, fresh = false)
                } catch (_: GeneralSecurityException) {
                    seal(plain, fresh = true)
                } catch (_: ProviderException) {
                    seal(plain, fresh = true)
                }
            } catch (error: GeneralSecurityException) {
                throw IOException(error)
            } catch (error: ProviderException) {
                throw IOException(error)
            }
        val pending = File(file.path + ".pending")
        pending.writeBytes(sealed)
        if (!pending.renameTo(file)) {
            pending.delete()
            throw IOException("Could not replace the saved session")
        }
    }

    fun delete() {
        file.delete()
    }

    private fun seal(plain: ByteArray, fresh: Boolean): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, key(fresh))
        return cipher.iv + cipher.doFinal(plain)
    }

    private companion object {
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val NONCE_BYTES = 12
        const val TAG_BITS = 128
    }
}

class CredentialVault(private val store: CredentialStore) {
    private var current: CredentialSnapshot? = store.load()
    private val observers = mutableListOf<(CredentialSnapshot?) -> Unit>()

    val credentials: CredentialSnapshot?
        @Synchronized get() = current

    @Synchronized
    fun observe(observer: (CredentialSnapshot?) -> Unit) {
        observers += observer
    }

    @Synchronized
    fun replace(credentials: CredentialSnapshot) {
        store.save(credentials)
        current = credentials
        observers.forEach { it(credentials) }
    }

    @Synchronized
    fun clear(ifMatching: CredentialSnapshot? = null): Boolean {
        if (ifMatching != null && current != ifMatching) return false
        current = null
        store.delete()
        observers.forEach { it(null) }
        return true
    }
}

fun credentialStore(context: Context, environment: CapEnvironment): CredentialStore =
    CredentialStore(File(context.noBackupFilesDir, "session"), environment.baseUrl, ::keystoreKey)

private const val KEYSTORE = "AndroidKeyStore"
private const val KEY_ALIAS = "so.cap.mobile.session"

private fun keystoreKey(fresh: Boolean): SecretKey {
    val keystore = KeyStore.getInstance(KEYSTORE).apply { load(null) }
    if (fresh) {
        keystore.deleteEntry(KEY_ALIAS)
    } else {
        (keystore.getKey(KEY_ALIAS, null) as? SecretKey)?.let {
            return it
        }
    }
    val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
    val spec =
        KeyGenParameterSpec.Builder(KEY_ALIAS, purposes)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
    return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE)
        .apply { init(spec) }
        .generateKey()
}
