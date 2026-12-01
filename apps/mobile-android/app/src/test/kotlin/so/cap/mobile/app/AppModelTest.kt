package so.cap.mobile.app

import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import java.io.File
import java.io.IOException
import kotlinx.coroutines.runBlocking
import org.junit.After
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
import so.cap.mobile.features.auth.SignInModel

class AppModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val session = ApiKeySession("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")
    private val credentials = CredentialSnapshot(session.apiKey, session.userId)
    private val callback = "cap://auth?api_key=${session.apiKey}&user_id=${session.userId}"
    private val clock = ModelClock()

    private var server: LoopbackServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun serve(handler: (RecordedRequest) -> Reply): CapEnvironment {
        val started = LoopbackServer.http(handler)
        server = started
        return checkNotNull(CapEnvironment.parse(started.origin, allowInsecureLocalhost = true))
    }

    private fun json(body: String, status: Int = 200) =
        Reply(status, mapOf("Content-Type" to "application/json"), body.toByteArray())

    private fun model(
        vault: CredentialVault,
        environment: CapEnvironment = CapEnvironment.PRODUCTION,
    ) =
        AppModel(
            vault,
            CapApi(environment, "Cap-Android/test", credentials = { vault.credentials }),
            clock.scope,
        )

    private fun emailSignIn(request: RecordedRequest): Reply =
        if (request.path.endsWith("/verify")) {
            json("""{"type":"api_key","apiKey":"${session.apiKey}","userId":"${session.userId}"}""")
        } else {
            json("""{"success":true}""")
        }

    private suspend fun typeTheCode(model: AppModel): SignInModel {
        val signIn = (model.phase.value as Phase.SignedOut).signIn
        signIn.email.setTextAndPlaceCursorAtEnd("richie@cap.so")
        checkNotNull(signIn.sendCode()).join()
        signIn.code.setTextAndPlaceCursorAtEnd("123456")
        checkNotNull(signIn.verify()).join()
        return signIn
    }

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

    @Test
    fun anEmailCodeSignsTheAppInAndSavesTheSession() = runBlocking {
        val files = SessionFiles(folder.root)
        val model = model(files.vault(), serve(::emailSignIn))

        typeTheCode(model)

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
    }

    @Test
    fun anEmailCodeWhoseSessionCannotBeSavedStaysSignedOutWithTheMessage() = runBlocking {
        val vault = SessionFiles(File(folder.root, "missing")).vault()
        val model = model(vault, serve(::emailSignIn))

        val signIn = typeTheCode(model)

        assertTrue(model.phase.value is Phase.SignedOut)
        assertEquals("Cap couldn't save your session securely. Try again.", signIn.errorMessage)
        assertNull(vault.credentials)
    }

    @Test
    fun anAuthCallbackSignsInWhileAProviderSignInIsPending() {
        val files = SessionFiles(folder.root)
        val model = model(files.vault())
        (model.phase.value as Phase.SignedOut).signIn.startProvider("google")

        model.open(callback)

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
    }

    @Test
    fun anAuthCallbackNobodyAskedForIsIgnored() {
        val files = SessionFiles(folder.root)
        val model = model(files.vault())

        model.open(callback)

        assertTrue(model.phase.value is Phase.SignedOut)
        assertNull(files.store().load())
    }

    @Test
    fun anAuthCallbackWhileSignedInDoesNotReplaceTheSession() {
        val files = SessionFiles(folder.root)
        files.store().save(credentials)
        val model = model(files.vault())

        model.open("cap://auth?api_key=1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e&user_id=user_empty")

        assertEquals(Phase.SignedIn(credentials), model.phase.value)
        assertEquals(credentials, files.store().load())
    }

    @Test
    fun aLinkThatIsNotAnAuthCallbackDoesNotEndAPendingSignIn() {
        val model = model(SessionFiles(folder.root).vault())
        val signIn = (model.phase.value as Phase.SignedOut).signIn
        signIn.startProvider("google")

        model.open("cap://s/abc123?api_key=${session.apiKey}&user_id=${session.userId}")
        model.open("https://cap.so/auth?api_key=${session.apiKey}&user_id=${session.userId}")

        assertEquals(SignInModel.Activity.Provider("google"), signIn.activity)
        assertTrue(model.phase.value is Phase.SignedOut)
    }
}
