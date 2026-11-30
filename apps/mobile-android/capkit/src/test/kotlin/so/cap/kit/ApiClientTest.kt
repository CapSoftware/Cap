package so.cap.kit

import com.sun.net.httpserver.Headers
import com.sun.net.httpserver.HttpServer
import java.io.EOFException
import java.io.IOException
import java.net.ConnectException
import java.net.InetSocketAddress
import java.net.NoRouteToHostException
import java.net.ProtocolException
import java.net.SocketException
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.time.Instant
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import javax.net.ssl.SSLHandshakeException
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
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

    @Test
    fun percentEncodesPathSegments() = runTest {
        LoopbackServer { Reply(200) }
            .use { server ->
                val api = server.api()
                val request = ApiRequest(path = listOf("api", "mobile", "comments", "a/b?c#d"))
                assertEquals(
                    "${server.environment.baseUrl}/api/mobile/comments/a%2Fb%3Fc%23d",
                    api.makeUrl(request),
                )
                assertEquals(
                    CapApiError.BadRequest,
                    failure {
                        api.makeUrl(ApiRequest(path = listOf("api", "mobile", "comments", "..")))
                    },
                )
                assertEquals(
                    CapApiError.BadRequest,
                    failure { api.makeUrl(ApiRequest(path = listOf("api", "", "x"))) },
                )
                api.send(request)
                assertEquals("/api/mobile/comments/a%2Fb%3Fc%23d", server.requests.single().path)
            }
    }

    @Test
    fun encodesQueryValuesAndDropsEmptyOnes() = runTest {
        LoopbackServer { Reply(200) }
            .use { server ->
                val query = listOf("a" to "x y&z=1+2/é", "b" to null, "c" to "", "d" to "~-._")
                server.api().send(ApiRequest(path = listOf("x"), query = query))
                assertEquals("a=x%20y%26z%3D1%2B2%2F%C3%A9&d=~-._", server.requests.single().query)
                server.api().send(ApiRequest(path = listOf("x")))
                assertNull(server.requests.last().query)
            }
    }

    @Test
    fun sendsTheFixedHeadersAndNothingElseOfOurs() = runTest {
        LoopbackServer { Reply(200, "ok") }
            .use { server ->
                val api = server.api()
                assertEquals("ok", api.send(ApiRequest(path = listOf("x"))))
                api.send(ApiRequest(path = listOf("x"), authenticated = false))
                val (signedIn, public) = server.requests
                assertEquals("GET", signedIn.method)
                assertEquals("application/json", signedIn.header("Accept"))
                assertEquals(TEST_USER_AGENT, signedIn.header("User-Agent"))
                assertEquals("Bearer ${testCredentials.apiKey}", signedIn.header("Authorization"))
                assertNull(signedIn.header("Content-Type"))
                assertEquals("", signedIn.body)
                assertEquals(TEST_USER_AGENT, public.header("User-Agent"))
                assertNull(public.header("Authorization"))
                assertTrue(server.requests.all { it.header("Cookie") == null })
                assertTrue(server.requests.all { it.header("X-Cap-Video-Access") == null })
            }
    }

    @Test
    fun sendsJSONBodiesWithEveryWritingMethod() = runTest {
        LoopbackServer { Reply(200) }
            .use { server ->
                val api = server.api()
                val body = buildJsonObject { put("title", "Démo") }
                val writing =
                    listOf(HttpMethod.POST, HttpMethod.PUT, HttpMethod.PATCH, HttpMethod.DELETE)
                for (method in writing) {
                    api.send(ApiRequest(method, path = listOf("x"), body = body))
                    api.send(ApiRequest(method, path = listOf("x")))
                }
                val requests = server.requests
                assertEquals(
                    writing.flatMap { listOf(it.name, it.name) },
                    requests.map { it.method },
                )
                for ((withBody, without) in requests.chunked(2)) {
                    assertEquals("application/json", withBody.header("Content-Type"))
                    assertEquals(body, withBody.json)
                    assertNull(without.header("Content-Type"))
                    assertEquals("", without.body)
                }
            }
    }

    @Test
    fun refusesToSendWithoutASessionOrWithAnUnsendableKey() = runTest {
        LoopbackServer { Reply(200) }
            .use { server ->
                val request = ApiRequest(path = listOf("x"))
                assertEquals(CapApiError.MissingSession, failure { server.api(null).send(request) })
                val unsendable = CredentialSnapshot(apiKey = "clé\nsecrète", userId = "user_123")
                assertEquals(
                    CapApiError.BadRequest,
                    failure { server.api(unsendable).send(request) },
                )
                assertEquals(emptyList<RecordedRequest>(), server.requests)
                server.api(null).send(ApiRequest(path = listOf("x"), authenticated = false))
                assertEquals(1, server.requests.size)
            }
    }

    @Test
    fun reportsUnauthorizedOnlyForRequestsThatCarriedCredentials() = runTest {
        LoopbackServer { Reply(if (it.path == "/gone") 403 else 401) }
            .use { server ->
                val calls = CopyOnWriteArrayList<CredentialSnapshot>()
                val api = server.api(onUnauthorized = calls::add)
                val public = ApiRequest(path = listOf("x"), authenticated = false)
                assertEquals(CapApiError.Unauthorized, failure { api.send(public) })
                assertEquals(
                    CapApiError.Forbidden,
                    failure { api.send(ApiRequest(path = listOf("gone"))) },
                )
                assertEquals(emptyList<CredentialSnapshot>(), calls.toList())
                assertEquals(
                    CapApiError.Unauthorized,
                    failure { api.send(ApiRequest(path = listOf("x"))) },
                )
                assertEquals(listOf(testCredentials), calls.toList())
            }
    }

    @Test
    fun retriesAGETOnceWhenTheConnectionDrops() = runTest {
        val drops = AtomicInteger(1)
        LoopbackServer { if (drops.getAndDecrement() > 0) null else Reply(200, "ok") }
            .use { server ->
                val api = server.api()
                assertEquals("ok", api.send(ApiRequest(path = listOf("x"))))
                assertEquals(2, server.requests.size)

                drops.set(2)
                assertEquals(
                    CapApiError.Offline,
                    failure { api.send(ApiRequest(path = listOf("x"))) },
                )
                assertEquals(4, server.requests.size)

                drops.set(1)
                val post = ApiRequest(HttpMethod.POST, path = listOf("x"))
                assertEquals(CapApiError.Offline, failure { api.send(post) })
                assertEquals(5, server.requests.size)
                assertEquals("ok", api.send(ApiRequest(path = listOf("x"))))
            }
    }

    @Test
    fun refusesRedirects() = runTest {
        LoopbackServer { Reply(302, headers = mapOf("Location" to "/elsewhere")) }
            .use { server ->
                val error = failure { server.api().send(ApiRequest(path = listOf("x"))) }
                assertEquals(CapApiError.UnexpectedStatus(302), error)
                assertEquals(listOf("/x"), server.requests.map { it.path })
            }
    }

    @Test
    fun mapsErrorStatusesAndUnreachableServers() = runTest {
        val server = LoopbackServer { Reply(it.path.removePrefix("/").toInt(), "{}") }
        val api = server.api()
        server.use {
            val statuses = listOf(400, 404, 409, 413, 422, 429, 500)
            assertEquals(
                statuses.map(CapApiError::from),
                statuses.map { failure { api.send(ApiRequest(path = listOf(it.toString()))) } },
            )
        }
        assertEquals(CapApiError.Offline, failure { api.send(ApiRequest(path = listOf("200"))) })
    }

    @Test
    fun undecodableBodiesBecomeInvalidResponse() = runTest {
        LoopbackServer { Reply(200, if (it.path == "/html") "<html>" else """{"success":"yes"}""") }
            .use { server ->
                val api = server.api()
                for (path in listOf("html", "json")) {
                    val error = failure { api.fetch<AuthConfig>(ApiRequest(path = listOf(path))) }
                    assertEquals(path, CapApiError.InvalidResponse, error)
                }
            }
    }

    @Test
    fun sendsAnUnlockOnlyForItsCapAndOnlyWhileItLasts() = runTest {
        LoopbackServer { Reply(200) }
            .use { server ->
                val api = server.api()
                val abc = CapId.parse("abc")!!
                val old = CapId.parse("old")!!
                api.rememberVideoAccess(
                    abc,
                    CapUnlock("sealed-token", Instant.parse("2099-01-01T00:00:00Z")),
                )
                api.rememberVideoAccess(
                    old,
                    CapUnlock("stale", Instant.parse("2001-01-01T00:00:00Z")),
                )
                assertTrue(api.hasVideoAccess(abc))
                assertFalse(api.hasVideoAccess(old))
                for (access in listOf(abc, old, CapId.parse("other"), null)) {
                    api.send(ApiRequest(path = listOf("x"), videoAccess = access))
                }
                api.send(ApiRequest(path = listOf("x"), authenticated = false, videoAccess = abc))
                assertEquals(
                    listOf("sealed-token", null, null, null, null),
                    server.requests.map { it.header("X-Cap-Video-Access") },
                )
                api.clearVideoAccess()
                assertFalse(api.hasVideoAccess(abc))
            }
    }

    @Test
    fun cancellingTheCallerCancelsTheRequest() = runTest {
        val arrived = CompletableDeferred<Unit>()
        val release = CountDownLatch(1)
        LoopbackServer {
            arrived.complete(Unit)
            release.await()
            Reply(200)
        }
            .use { server ->
                val call = async {
                    runCatching { server.api().send(ApiRequest(path = listOf("x"))) }
                }
                arrived.await()
                call.cancelAndJoin()
                release.countDown()
                assertTrue(call.isCancelled)
            }
    }
}

internal class RecordedRequest(
    val method: String,
    val path: String,
    val query: String?,
    private val headers: Headers,
    val body: String,
) {
    fun header(name: String): String? = headers.getFirst(name)

    val json: JsonObject
        get() = CapJson.json.parseToJsonElement(body).jsonObject
}

internal class Reply(
    val status: Int,
    val body: String = "",
    val headers: Map<String, String> = emptyMap(),
)

internal class LoopbackServer(private val responder: (RecordedRequest) -> Reply?) : AutoCloseable {
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    private val recorded = CopyOnWriteArrayList<RecordedRequest>()

    val requests: List<RecordedRequest>
        get() = recorded.toList()

    val environment: CapEnvironment
        get() =
            CapEnvironment.parse(
                "http://127.0.0.1:${server.address.port}",
                allowInsecureLocalhost = true,
            )!!

    init {
        server.createContext("/") { exchange ->
            val request =
                RecordedRequest(
                    exchange.requestMethod,
                    exchange.requestURI.rawPath,
                    exchange.requestURI.rawQuery,
                    exchange.requestHeaders,
                    exchange.requestBody.readBytes().decodeToString(),
                )
            recorded += request
            val reply = responder(request)
            if (reply == null) {
                exchange.close()
                return@createContext
            }
            val bytes = reply.body.toByteArray()
            reply.headers.forEach { (name, value) -> exchange.responseHeaders.add(name, value) }
            exchange.sendResponseHeaders(
                reply.status,
                if (bytes.isEmpty()) -1 else bytes.size.toLong(),
            )
            exchange.responseBody.use { it.write(bytes) }
        }
        server.start()
    }

    fun api(
        credentials: CredentialSnapshot? = testCredentials,
        onUnauthorized: (CredentialSnapshot) -> Unit = {},
    ) = CapApi(environment, TEST_USER_AGENT, { credentials }, onUnauthorized)

    override fun close() = server.stop(0)
}

internal const val TEST_USER_AGENT = "Cap-Android/1.2.3 (45)"

internal val testCredentials =
    CredentialSnapshot(apiKey = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", userId = "user_123")

internal suspend fun failure(block: suspend () -> Unit): CapApiError {
    try {
        block()
    } catch (exception: CapApiException) {
        return exception.error
    }
    throw AssertionError("Expected a CapApiException")
}
