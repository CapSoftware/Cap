package so.cap.mobile.app

import java.io.File
import java.io.IOException
import java.security.InvalidKeyException
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CredentialSnapshot

class CredentialVaultTest {
    @get:Rule val folder = TemporaryFolder()

    private val key = newKey()
    private val credentials =
        CredentialSnapshot("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")

    private val file: File
        get() = File(folder.root, "session")

    private fun newKey(): SecretKey =
        KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()

    private fun store(origin: String = "https://cap.so", key: SecretKey = this.key) =
        CredentialStore(file, origin) { key }

    private fun contains(haystack: ByteArray, needle: String): Boolean =
        String(haystack, Charsets.ISO_8859_1).contains(needle)

    @Test
    fun clearOnlyRemovesMatchingCredentials() {
        val store = store()
        store.save(credentials)
        val vault = CredentialVault(store)
        val newer = CredentialSnapshot("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "user_123")
        vault.replace(newer)

        assertFalse(vault.clear(ifMatching = credentials))
        assertEquals(newer, vault.credentials)
        assertEquals(newer, store.load())

        assertTrue(vault.clear(ifMatching = newer))
        assertNull(vault.credentials)
        assertNull(store.load())
        assertFalse(file.exists())
    }

    @Test
    fun aMissingSessionStaysSignedOut() {
        val vault = CredentialVault(store())
        assertNull(vault.credentials)

        store().save(credentials)

        assertNull(vault.credentials)
    }

    @Test
    fun aSavedSessionIsReadByANewVault() {
        CredentialVault(store()).replace(credentials)

        assertEquals(credentials, CredentialVault(store()).credentials)
    }

    @Test
    fun clearWithNothingToMatchAlwaysClears() {
        val vault = CredentialVault(store())
        vault.replace(credentials)

        assertTrue(vault.clear())

        assertNull(vault.credentials)
        assertNull(store().load())
    }

    @Test
    fun theFileOnDiskHoldsNeitherTheKeyNorTheUser() {
        store().save(credentials)

        val bytes = file.readBytes()
        assertFalse(contains(bytes, credentials.apiKey))
        assertFalse(contains(bytes, credentials.userId))
        assertFalse(contains(bytes, "apiKey"))
        assertEquals(listOf("session"), folder.root.list()?.toList())
    }

    @Test
    fun savingTheSameSessionTwiceWritesDifferentBytes() {
        store().save(credentials)
        val first = file.readBytes()
        store().save(credentials)

        assertNotEquals(first.toList(), file.readBytes().toList())
        assertEquals(credentials, store().load())
    }

    @Test
    fun aSessionSavedForAnotherServerIsNotRead() {
        store(origin = "https://cap.so").save(credentials)

        assertNull(store(origin = "http://localhost:4310").load())
        assertEquals(credentials, store(origin = "https://cap.so").load())
    }

    @Test
    fun aChangedFileReadsAsNoSession() {
        store().save(credentials)
        val bytes = file.readBytes()
        bytes[bytes.lastIndex] = (bytes.last().toInt() xor 1).toByte()
        file.writeBytes(bytes)

        assertNull(store().load())
    }

    @Test
    fun aFileSealedWithAnotherKeyReadsAsNoSession() {
        store(key = newKey()).save(credentials)

        assertNull(store().load())
    }

    @Test
    fun aFileTooShortToHoldASessionReadsAsNoSession() {
        file.writeBytes(ByteArray(12))

        assertNull(store().load())
    }

    @Test
    fun anImplausibleSavedSessionIsNotRead() {
        store().save(CredentialSnapshot("short", "user_richie"))
        assertNull(store().load())

        store().save(CredentialSnapshot(credentials.apiKey, "not a user id"))
        assertNull(store().load())
    }

    @Test
    fun aKeyThatCanNoLongerBeUsedIsReplacedOnSave() {
        var replaced = false
        val store =
            CredentialStore(file, "https://cap.so") { fresh ->
                if (fresh) replaced = true
                if (!replaced) throw InvalidKeyException("This key can no longer be used")
                key
            }

        CredentialVault(store).replace(credentials)

        assertTrue(replaced)
        assertEquals(credentials, CredentialVault(store).credentials)
    }

    @Test
    fun aSaveThatFailsWithAFreshKeyIsAnError() {
        val store =
            CredentialStore(file, "https://cap.so") {
                throw InvalidKeyException("This key can no longer be used")
            }

        assertThrows(IOException::class.java) { store.save(credentials) }
        assertFalse(file.exists())
    }
}
