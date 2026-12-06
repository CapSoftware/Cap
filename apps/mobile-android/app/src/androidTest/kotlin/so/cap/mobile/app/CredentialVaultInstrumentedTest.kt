package so.cap.mobile.app

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import java.security.KeyStore
import javax.crypto.KeyGenerator
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.CapEnvironment
import so.cap.kit.CredentialSnapshot
import so.cap.mobile.FreshAppState

@RunWith(AndroidJUnit4::class)
class CredentialVaultInstrumentedTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    private val context: Context = ApplicationProvider.getApplicationContext()
    private val credentials =
        CredentialSnapshot("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")
    private val file = File(context.noBackupFilesDir, "session")

    private fun store() = credentialStore(context, CapEnvironment.PRODUCTION)

    @After
    fun removeTheSessionAndItsKey() {
        store().delete()
        KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(ALIAS)
    }

    @Test
    fun aKeyThatCanNoLongerBeUsedIsReplacedOnSave() {
        val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val unusable =
            KeyGenParameterSpec.Builder(ALIAS, purposes)
                .setBlockModes(KeyProperties.BLOCK_MODE_CBC)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_PKCS7)
                .build()
        KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
            .apply { init(unusable) }
            .generateKey()

        CredentialVault(store()).replace(credentials)

        assertEquals(credentials, CredentialVault(store()).credentials)
    }

    @Test
    fun aSessionRoundTripsThroughTheKeystore() {
        CredentialVault(store()).replace(credentials)

        assertEquals(credentials, CredentialVault(store()).credentials)

        val bytes = String(file.readBytes(), Charsets.ISO_8859_1)
        assertFalse(bytes.contains(credentials.apiKey))
        assertFalse(bytes.contains(credentials.userId))

        val keystore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        assertTrue(keystore.containsAlias(ALIAS))
        assertNull(keystore.getKey(ALIAS, null).encoded)

        assertTrue(CredentialVault(store()).clear(ifMatching = credentials))
        assertFalse(file.exists())
        assertNull(CredentialVault(store()).credentials)
    }

    private companion object {
        const val ALIAS = "so.cap.mobile.session"
    }
}
