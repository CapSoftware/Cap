package so.cap.mobile.app

import java.io.File
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.ApiKeySession
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment
import so.cap.kit.CredentialSnapshot

class AppModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val session = ApiKeySession("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")
    private val credentials = CredentialSnapshot(session.apiKey, session.userId)
    private val clock = ModelClock()

    private fun model(vault: CredentialVault) =
        AppModel(
            vault,
            CapApi(
                CapEnvironment.PRODUCTION,
                "Cap-Android/test",
                credentials = { vault.credentials },
            ),
            clock.scope,
        )

    @Test
    fun startsSignedOutWithNoSavedSession() {
        val model = model(SessionFiles(folder.root).vault())

        assertTrue(model.phase.value is Phase.SignedOut)
    }

    @Test
    fun startsSignedInWithTheSavedSession() {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)

        val model = model(files.vault())

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
    }

    @Test
    fun completingSignInSavesTheSessionAndSignsIn() {
        val files = SessionFiles(folder.root)
        val model = model(files.vault())

        model.completeSignIn(session)

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(Phase.SignedIn(credentials), model(files.vault()).phase.value)
    }

    @Test
    fun aSessionThatCannotBeSavedLeavesTheAppSignedOut() {
        val files = SessionFiles(File(folder.root, "missing"))
        val vault = files.vault()
        val model = model(vault)

        assertThrows(IOException::class.java) { model.completeSignIn(session) }

        assertTrue(model.phase.value is Phase.SignedOut)
        assertNull(vault.credentials)
    }
}
