package so.cap.kit

import java.io.EOFException
import java.io.IOException
import java.net.ConnectException
import java.net.NoRouteToHostException
import java.net.ProtocolException
import java.net.SocketException
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import javax.net.ssl.SSLHandshakeException
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.serialization.SerializationException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ApiClientTest {
    @Test
    fun mapsStatusCodes() {
        assertNull(CapApiError.from(204))
        assertEquals(CapApiError.Forbidden, CapApiError.from(403))
        assertEquals(CapApiError.RateLimited, CapApiError.from(429))
        assertEquals(CapApiError.Server(503), CapApiError.from(503))
        assertEquals(CapApiError.UnexpectedStatus(302), CapApiError.from(302))
        assertEquals(CapApiError.Offline, CapApiError.from(UnknownHostException("cap.so")))
        assertEquals(CapApiError.Cancelled, CapApiError.from(CancellationException()))
    }

    @Test
    fun mapsEveryStatusTheServerUses() {
        val expected =
            mapOf(
                200 to null,
                299 to null,
                400 to CapApiError.BadRequest,
                422 to CapApiError.BadRequest,
                401 to CapApiError.Unauthorized,
                404 to CapApiError.NotFound,
                410 to CapApiError.NotFound,
                409 to CapApiError.Conflict,
                413 to CapApiError.PayloadTooLarge,
                500 to CapApiError.Server(500),
                599 to CapApiError.Server(599),
                100 to CapApiError.UnexpectedStatus(100),
                418 to CapApiError.UnexpectedStatus(418),
                600 to CapApiError.UnexpectedStatus(600),
            )
        for ((status, error) in expected) {
            assertEquals(status.toString(), error, CapApiError.from(status))
        }
    }

    @Test
    fun mapsTransportFailures() {
        val expected =
            listOf(
                CapApiException(CapApiError.Conflict) to CapApiError.Conflict,
                SerializationException("bad") to CapApiError.InvalidResponse,
                SocketTimeoutException("timeout") to CapApiError.TimedOut,
                ConnectException("Connection refused") to CapApiError.Offline,
                NoRouteToHostException("No route to host") to CapApiError.Offline,
                SocketException("Connection reset") to CapApiError.Offline,
                EOFException() to CapApiError.Offline,
                IOException("unexpected end of stream", EOFException()) to CapApiError.Offline,
                ProtocolException("Unexpected status line") to CapApiError.InvalidResponse,
                SSLHandshakeException("bad certificate") to
                    CapApiError.Transport("SSLHandshakeException"),
                IllegalStateException("closed") to CapApiError.Transport("IllegalStateException"),
            )
        for ((failure, error) in expected) {
            assertEquals(failure.toString(), error, CapApiError.from(failure))
        }
    }

    @Test
    fun errorCopyMatchesIOS() {
        val copy =
            mapOf(
                CapApiError.Unauthorized to "Your session expired. Sign in again.",
                CapApiError.MissingSession to "Your session expired. Sign in again.",
                CapApiError.Forbidden to "You don't have access to this.",
                CapApiError.NotFound to
                    "This couldn't be found. It may have been deleted or moved.",
                CapApiError.BadRequest to
                    "Cap couldn't accept that. Check the details and try again.",
                CapApiError.Conflict to "This changed somewhere else. Refresh and try again.",
                CapApiError.PayloadTooLarge to "That file is too large.",
                CapApiError.RateLimited to "Too many attempts. Wait a moment and try again.",
                CapApiError.Server(500) to "Cap is having trouble right now. Try again shortly.",
                CapApiError.UnexpectedStatus(302) to "Something went wrong. Try again.",
                CapApiError.Offline to "You're offline. Check your connection and try again.",
                CapApiError.TimedOut to "The request timed out. Try again.",
                CapApiError.Cancelled to "The request was cancelled.",
                CapApiError.InvalidResponse to
                    "Cap sent an unexpected response. Update the app or try again.",
                CapApiError.Transport("x") to
                    "Couldn't reach Cap. Check your connection and try again.",
            )
        for ((error, text) in copy) {
            assertEquals(text, error.description)
            assertEquals(text, CapApiException(error).message)
        }
        val retryable =
            setOf(
                CapApiError.Offline,
                CapApiError.TimedOut,
                CapApiError.Server(500),
                CapApiError.Transport("x"),
                CapApiError.RateLimited,
            )
        assertEquals(retryable, copy.keys.filter { it.isRetryable }.toSet())
    }

    @Test
    fun onlyAnEstablishedConnectionCountsAsLost() {
        assertTrue(SocketException("Connection reset").isLostConnection())
        assertTrue(EOFException().isLostConnection())
        assertTrue(IOException("unexpected end of stream", EOFException()).isLostConnection())
        assertFalse(ConnectException("Connection refused").isLostConnection())
        assertFalse(NoRouteToHostException("No route to host").isLostConnection())
        assertFalse(UnknownHostException("cap.so").isLostConnection())
        assertFalse(SocketTimeoutException("timeout").isLostConnection())
    }
}
