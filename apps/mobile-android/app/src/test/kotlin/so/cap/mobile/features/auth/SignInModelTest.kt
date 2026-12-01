package so.cap.mobile.features.auth

import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment
import so.cap.mobile.app.LoopbackServer
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply

class SignInModelTest {
    private val clock = ModelClock()
    private var server: LoopbackServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun json(body: String, status: Int = 200) =
        Reply(status, mapOf("Content-Type" to "application/json"), body.toByteArray())

    private fun model(handler: (RecordedRequest) -> Reply): SignInModel {
        val started = LoopbackServer.http(handler)
        server = started
        val environment =
            checkNotNull(CapEnvironment.parse(started.origin, allowInsecureLocalhost = true))
        return SignInModel(
            CapApi(environment, "Cap-Android/test", credentials = { null }),
            clock.scope,
        )
    }

    private val requests: List<RecordedRequest>
        get() = checkNotNull(server).requests

    @Test
    fun anInvalidEmailIsRefusedWithoutARequest() {
        val model = model { json("""{"success":true}""") }
        model.email.setTextAndPlaceCursorAtEnd("richie@cap")

        assertFalse(model.canSubmitEmail)
        assertNull(model.sendCode())

        assertEquals("Enter a valid email address.", model.errorMessage)
        assertEquals(SignInModel.Step.Start, model.step)
        assertTrue(requests.isEmpty())
    }

    @Test
    fun sendingACodeNormalisesTheEmailAndMovesToTheCodeStep() = runBlocking {
        val model = model { json("""{"success":true}""") }
        model.email.setTextAndPlaceCursorAtEnd("  Richie@Cap.so ")

        assertTrue(model.canSubmitEmail)
        checkNotNull(model.sendCode()).join()

        val request = requests.single()
        assertEquals("POST", request.method)
        assertEquals("/api/mobile/session/email/request", request.path)
        assertEquals("""{"email":"richie@cap.so"}""", request.body)
        assertNull(request.headers["authorization"])
        assertEquals(SignInModel.Step.Code("richie@cap.so"), model.step)
        assertNull(model.errorMessage)
        assertNull(model.activity)
    }

    @Test
    fun aSecondSendWhileTheFirstIsInFlightDoesNothing() = runBlocking {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val model = model {
            arrived.complete(Unit)
            runBlocking { release.await() }
            json("""{"success":true}""")
        }
        model.email.setTextAndPlaceCursorAtEnd("richie@cap.so")

        val first = checkNotNull(model.sendCode())
        arrived.await()
        assertEquals(SignInModel.Activity.Email, model.activity)
        assertFalse(model.canSubmitEmail)
        assertNull(model.sendCode())
        assertNull(model.errorMessage)

        release.complete(Unit)
        first.join()
        assertEquals(1, requests.size)
        assertEquals(SignInModel.Step.Code("richie@cap.so"), model.step)
    }

    @Test
    fun aFailedSendStaysOnTheStartStepWithTheError() = runBlocking {
        val model = model { json("{}", status = 500) }
        model.email.setTextAndPlaceCursorAtEnd("richie@cap.so")

        checkNotNull(model.sendCode()).join()

        assertEquals(SignInModel.Step.Start, model.step)
        assertEquals("Cap is having trouble right now. Try again shortly.", model.errorMessage)
        assertNull(model.activity)
    }

    @Test
    fun differentEmailReturnsToTheStartStepAndKeepsTheAddress() = runBlocking {
        val model = model { json("""{"success":true}""") }
        model.email.setTextAndPlaceCursorAtEnd("richie@cap.so")
        checkNotNull(model.sendCode()).join()

        model.useDifferentEmail()

        assertEquals(SignInModel.Step.Start, model.step)
        assertEquals("richie@cap.so", model.email.text.toString())
        assertNull(model.errorMessage)
    }
}
