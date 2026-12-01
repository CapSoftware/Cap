package so.cap.mobile.app

import java.io.File
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.ApiKeySession
import so.cap.kit.CredentialSnapshot

class AppModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val session = ApiKeySession("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")
    private val credentials = CredentialSnapshot(session.apiKey, session.userId)

    @Test
    fun startsSignedOutWithNoSavedSession() {
        val model = AppModel(SessionFiles(folder.root).vault())

        assertEquals(Phase.SignedOut, model.phase.value)
    }

    @Test
    fun startsSignedInWithTheSavedSession() {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)

        val model = AppModel(files.vault())

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
    }

    @Test
    fun completingSignInSavesTheSessionAndSignsIn() {
        val files = SessionFiles(folder.root)
        val model = AppModel(files.vault())

        model.completeSignIn(session)

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(Phase.SignedIn(credentials), AppModel(files.vault()).phase.value)
    }

    @Test
    fun aSessionThatCannotBeSavedLeavesTheAppSignedOut() {
        val files = SessionFiles(File(folder.root, "missing"))
        val vault = files.vault()
        val model = AppModel(vault)

        assertThrows(IOException::class.java) { model.completeSignIn(session) }

        assertEquals(Phase.SignedOut, model.phase.value)
        assertNull(vault.credentials)
    }
}
