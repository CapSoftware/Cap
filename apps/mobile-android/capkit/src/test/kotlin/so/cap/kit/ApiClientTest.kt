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
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.OkHttpClient
import okhttp3.Request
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
    fun sendsARequestOnceWhenTheServerAsksForAnImmediateRetry() = runTest {
        LoopbackServer { Reply(503, headers = mapOf("Retry-After" to "0")) }
            .use { server ->
                val api = server.api()
                val body = buildJsonObject { put("content", "hello") }
                val requests =
                    listOf(
                        ApiRequest(HttpMethod.POST, path = listOf("x"), body = body),
                        ApiRequest(HttpMethod.POST, path = listOf("x")),
                        ApiRequest(HttpMethod.PUT, path = listOf("x"), body = body),
                        ApiRequest(HttpMethod.PATCH, path = listOf("x"), body = body),
                        ApiRequest(HttpMethod.DELETE, path = listOf("x")),
                        ApiRequest(path = listOf("x")),
                    )
                for (request in requests) {
                    assertEquals(CapApiError.Server(503), failure { api.send(request) })
                }
                assertEquals(
                    listOf("POST", "POST", "PUT", "PATCH", "DELETE", "GET"),
                    server.requests.map { it.method },
                )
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

    @Test
    fun attachesBearerOnlyToAuthenticatedRequests() = runTest {
        LoopbackServer { request ->
            if (request.path == "/api/mobile/session/config") cannedReply(request)
            else Reply(200, fixture("bootstrap"))
        }
            .use { server ->
                val api = server.api()
                val config = api.authConfig()
                assertFalse(config.googleAuthAvailable)
                api.bootstrap()
                val requests = server.requests
                assertNull(requests[0].header("Authorization"))
                assertEquals(
                    "Bearer ${testCredentials.apiKey}",
                    requests[1].header("Authorization"),
                )
                assertEquals("/api/mobile/bootstrap", requests[1].path)
                assertTrue(requests.all { it.header("Cookie") == null })
            }
    }

    @Test
    fun refusesAuthenticatedRequestsWithoutSession() = runTest {
        LoopbackServer { Reply(200, "{}") }
            .use { server ->
                assertEquals(CapApiError.MissingSession, failure { server.api(null).bootstrap() })
                assertEquals(emptyList<RecordedRequest>(), server.requests)
            }
    }

    @Test
    fun dropsEmptyQueryItemsAndClampsPaging() = runTest {
        LoopbackServer { Reply(200, fixture("caps")) }
            .use { server ->
                server.api().listCaps(folderId = null, spaceId = "space_1", page = 0, limit = 500)
                assertEquals("spaceId=space_1&page=1&limit=50", server.requests.single().query)
            }
    }

    @Test
    fun reportsUnauthorizedWithTheCredentialsThatFailed() = runTest {
        LoopbackServer { Reply(401) }
            .use { server ->
                val calls = CopyOnWriteArrayList<CredentialSnapshot>()
                val api = server.api(onUnauthorized = calls::add)
                assertEquals(CapApiError.Unauthorized, failure { api.bootstrap() })
                assertEquals(listOf(testCredentials), calls.toList())
            }
    }

    @Test
    fun doesNotSignOutOnPublicUnauthorized() = runTest {
        LoopbackServer { Reply(401) }
            .use { server ->
                val calls = CopyOnWriteArrayList<CredentialSnapshot>()
                val api = server.api(onUnauthorized = calls::add)
                assertEquals(CapApiError.Unauthorized, failure { api.authConfig() })
                assertEquals(emptyList<CredentialSnapshot>(), calls.toList())
            }
    }

    @Test
    fun invalidJSONBecomesInvalidResponse() = runTest {
        LoopbackServer { Reply(200, "<html>") }
            .use { server ->
                assertEquals(CapApiError.InvalidResponse, failure { server.api().bootstrap() })
            }
    }

    @Test
    fun encodesExplicitNullsWhereTheContractRequiresThem() = runTest {
        val cap = json(fixture("cap-detail")).getValue("cap").toString()
        LoopbackServer { request ->
            when (request.path) {
                "/api/mobile/caps/cap_1/password" -> Reply(200, cap)
                "/api/mobile/organization/settings" -> Reply(200, fixture("org-settings"))
                else -> cannedReply(request)
            }
        }
            .use { server ->
                val api = server.api()
                val id = CapId.parse("cap_1")!!
                api.updateProfile(name = "R", lastName = null)
                api.updatePassword(id, password = null)
                api.updateOrganizationSettings(name = "Cap", allowedEmailDomain = null)
                api.createReaction(id, emoji = "👍", timestamp = null)
                api.createComment(id, content = "Hi", timestamp = null)

                val bodies = server.requests.map { it.json }
                assertEquals(JsonNull, bodies[0]["lastName"])
                assertEquals(JsonNull, bodies[1]["password"])
                assertEquals(JsonNull, bodies[2]["allowedEmailDomain"])
                assertEquals(JsonNull, bodies[3]["timestamp"])
                assertEquals(JsonNull, bodies[4]["timestamp"])
                assertFalse("parentCommentId" in bodies[4])
                assertEquals(
                    listOf("PATCH", "PATCH", "PATCH", "POST", "POST"),
                    server.requests.map { it.method },
                )
                assertTrue(server.requests.all { it.header("Content-Type") == "application/json" })
            }
    }

    @Test
    fun emailRequestsNormalizeAddresses() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            api.requestEmailCode(email = " Richie@Cap.so ")
            val session = api.verifyEmailCode(email = "Richie@Cap.so", code = "123456")
            assertEquals("user_123", session.userId)
            val bodies = server.requests.map { it.json }
            assertEquals(json("""{"email":"richie@cap.so"}"""), bodies[0])
            assertEquals(json("""{"email":"richie@cap.so","code":"123456"}"""), bodies[1])
            assertTrue(server.requests.all { it.header("Authorization") == null })
        }
    }

    @Test
    fun registersAndRemovesPushTokens() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            api.registerPushToken("ab12", PushEnvironment.SANDBOX)
            api.removePushToken("ab12")
            val requests = server.requests
            assertEquals(
                listOf("/api/mobile/user/push-tokens", "/api/mobile/user/push-tokens/remove"),
                requests.map { it.path },
            )
            assertEquals(listOf("POST", "POST"), requests.map { it.method })
            assertTrue(
                requests.all { it.header("Authorization") == "Bearer ${testCredentials.apiKey}" }
            )
            assertEquals(json("""{"token":"ab12","environment":"sandbox"}"""), requests[0].json)
            assertEquals(json("""{"token":"ab12"}"""), requests[1].json)
        }
    }

    @Test
    fun sharingSendsLinkAccessOnlyWhenChosen() = runTest {
        LoopbackServer { Reply(200, CAP_JSON.replace("}", ""","linkAccess":"anyone"}""")) }
            .use { server ->
                val api = server.api()
                val id = CapId.parse("cap_1")!!
                api.updateSharing(id, isPublic = false)
                val opened = api.updateSharing(id, isPublic = true, linkAccess = LinkAccess.ANYONE)
                api.updateSharing(id, isPublic = true, linkAccess = LinkAccess.RESTRICTED)
                val requests = server.requests
                assertTrue(
                    requests.all {
                        it.path == "/api/mobile/caps/cap_1/sharing" && it.method == "PATCH"
                    }
                )
                assertEquals(json("""{"public":false}"""), requests[0].json)
                assertEquals(json("""{"public":true,"linkAccess":"anyone"}"""), requests[1].json)
                assertEquals(
                    json("""{"public":true,"linkAccess":"restricted"}"""),
                    requests[2].json,
                )
                assertEquals(LinkAccess.ANYONE, opened.linkAccess)
            }
    }

    @Test
    fun sharingAudienceUsesTheCapAudienceEndpoint() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val audience = server.api().sharingAudience(checkNotNull(CapId.parse("cap_1")))

            assertTrue(audience.hasOrganizationRestriction)
            assertTrue(audience.canOpenToAnyone)
            server.assertShapes(Shape("GET", "/api/mobile/caps/cap_1/sharing/audience"))
        }
    }

    @Test
    fun rejectsImplausibleSessionsFromVerify() = runTest {
        LoopbackServer { Reply(200, """{"type":"api_key","apiKey":"x","userId":"user_123"}""") }
            .use { server ->
                val error = failure {
                    server.api().verifyEmailCode(email = "r@cap.so", code = "123456")
                }
                assertEquals(CapApiError.InvalidResponse, error)
            }
    }

    @Test
    fun sessionRequestURLUsesFixedRedirect() {
        val url =
            productionApi().sessionRequestUrl(provider = "google", state = "abc_DEF-0123456789")
        assertEquals(
            "https://cap.so/api/mobile/session/request?redirectUri=cap%3A%2F%2Fauth&provider=google" +
                "&state=abc_DEF-0123456789",
            url,
        )
        val parts = UrlParts.parse(url)!!
        assertEquals("cap.so", parts.host)
        assertEquals("/api/mobile/session/request", parts.path)
        assertEquals(
            listOf(
                "redirectUri" to "cap://auth",
                "provider" to "google",
                "state" to "abc_DEF-0123456789",
            ),
            parts.queryItems,
        )
    }

    @Test
    fun authorizationHeaderOnlyForCapOrigin() {
        val api = productionApi()
        assertEquals(
            "Bearer ${testCredentials.apiKey}",
            api.authorizationHeader("https://cap.so/api/mobile/caps/x/thumbnail"),
        )
        assertNull(api.authorizationHeader("https://s3.amazonaws.com/x"))
        assertNull(api.authorizationHeader("http://cap.so/x"))
        assertNull(productionApi(credentials = null).authorizationHeader("https://cap.so/x"))
    }

    @Test
    fun credentialsFollowTheHostTheHTTPClientConnectsTo() {
        val api = productionApi()
        for (url in
            listOf(
                "https://evil.example\\@cap.so/x",
                "https://evil.example:443\\@cap.so:443/x",
                "https://evil.example\\.cap.so/x",
                "https://cap.so@evil.example/x",
                "https://cap.so:443@evil.example:444/x",
                "https://evil.example#@cap.so/x",
                "https://evil.example?@cap.so/x",
                "https://evil.example/@cap.so/x",
                "https://cap.so%2Eevil.example/x",
                "https://cap.so%00.evil.example/x",
                "https://cap.so;evil.example/x",
                "https://cap.so,evil.example/x",
                "https://cap.so./x",
                "https://cap.so:444/x",
                "https://cap.so:443:444/x",
                "https://cap.so\t/x",
                "https://cap.so\n.evil.example/x",
                "https://ca\tp.so/x",
                "ht\ttps://cap.so/x",
                "https://cap.so /x",
                "https://сap.so/x",
                "http:\\\\cap.so/x",
                "//cap.so/x",
                "cap.so/x",
            )) {
            assertFalse(url, CapEnvironment.PRODUCTION.isSameOrigin(url))
            assertNull(url, api.authorizationHeader(url))
            assertEquals(url, emptyMap<String, String>(), api.mediaHeaders(url))
        }
        for (url in
            listOf(
                "https://cap.so\\@evil.example/x",
                "https://evil.example%2f@cap.so/x",
                "https://evil.example@cap.so/x",
                "https://evil.example\t@cap.so/x",
                "HTTPS://CAP.SO/x",
                "https://cap.so:0443/x",
                "https://cap。so/x",
                "https://ｃａｐ.so/x",
                "https:\\\\cap.so/x",
                "https:cap.so/x",
                " https://cap.so/x ",
            )) {
            assertTrue(url, CapEnvironment.PRODUCTION.isSameOrigin(url))
            assertEquals(url, "Bearer ${testCredentials.apiKey}", api.authorizationHeader(url))
        }
    }

    @Test
    fun hostileMediaURLsNeverCarryCredentialsToAnotherServer() = runTest {
        LoopbackServer(::cannedReply).use { cap ->
            LoopbackServer { Reply(200) }
                .use { other ->
                    val api = cap.api()
                    api.unlockCap(CapId.parse("cap_1")!!, password = "pw")
                    val capHost = cap.environment.baseUrl.removePrefix("http://")
                    val otherHost = other.environment.baseUrl.removePrefix("http://")
                    val path = "api/mobile/caps/cap_1/thumbnail"
                    val toOther =
                        listOf(
                            "http://$otherHost\\@$capHost/$path",
                            "http://$otherHost\\.$capHost/$path",
                            "http://$capHost@$otherHost/$path",
                            "http://$otherHost#@$capHost/$path",
                            "http://$otherHost?@$capHost/$path",
                            "http://$otherHost/@$capHost/$path",
                            "HTTP:\\\\$otherHost/$path#$capHost",
                        )
                    val toCapUnderAnotherName =
                        "http://localhost:${capHost.substringAfter(':')}/$path"
                    val toCap =
                        listOf(
                            "http://$capHost/$path",
                            "HTTP://$capHost/$path",
                            "http://$otherHost%2f@$capHost/$path",
                            "http://$otherHost\t@$capHost/$path",
                            "http://$capHost\\@$otherHost/$path",
                        )
                    val client = OkHttpClient()
                    for (url in toOther + toCapUnderAnotherName + toCap) {
                        val request = Request.Builder().url(url)
                        api.mediaHeaders(url).forEach { (name, value) ->
                            request.header(name, value)
                        }
                        client.newCall(request.build()).execute().close()
                    }

                    val fetches = cap.requests.filter { it.method == "GET" }
                    val strays = other.requests + fetches.filter { it.header("Host") != capHost }
                    assertEquals(toOther.size, other.requests.size)
                    assertEquals(toOther.size + 1, strays.size)
                    for (request in strays) {
                        assertNull(request.path, request.header("Authorization"))
                        assertNull(request.path, request.header("X-Cap-Video-Access"))
                    }
                    val served = fetches.filter { it.header("Host") == capHost }
                    assertEquals(toCap.size, served.size)
                    assertTrue(
                        served.all {
                            it.header("Authorization") == "Bearer ${testCredentials.apiKey}"
                        }
                    )
                    assertEquals("sealed-token", served.first().header("X-Cap-Video-Access"))
                }
        }
    }

    @Test
    fun capStatusesDedupesAndCaps() = runTest {
        LoopbackServer { Reply(200, """{"caps":[]}""") }
            .use { server ->
                val api = server.api()
                api.capStatuses(ids = (0 until 40).map { "cap_${it % 30}" })
                val ids =
                    server.requests[0].json.getValue("ids").jsonArray.map {
                        it.jsonPrimitive.content
                    }
                assertEquals(25, ids.size)
                assertEquals(25, ids.toSet().size)
                assertEquals(ids.sorted(), ids)
                api.capStatuses(ids = emptyList())
                assertEquals(1, server.requests.size)
            }
    }

    @Test
    fun passwordUnlockIsSentOnlyForThatCap() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val abc = CapId.parse("cap_1")!!
            val other = CapId.parse("other")!!
            api.unlockCap(abc, password = "hunter2")
            api.capAccess(abc)
            api.capAccess(other)
            val requests = server.requests
            assertNull(requests[0].header("X-Cap-Video-Access"))
            assertEquals(json("""{"password":"hunter2"}"""), requests[0].json)
            assertEquals("sealed-token", requests[1].header("X-Cap-Video-Access"))
            assertNull(requests[2].header("X-Cap-Video-Access"))
            api.clearVideoAccess()
            assertFalse(api.hasVideoAccess(abc))
        }
    }

    @Test
    fun unlockTravelsOnlyWithThatCapsThumbnail() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val origin = server.environment.baseUrl
            api.unlockCap(CapId.parse("cap_1")!!, password = "pw")
            fun unlock(url: String) = api.mediaHeaders(url)["X-Cap-Video-Access"]
            assertEquals("sealed-token", unlock("$origin/api/mobile/caps/cap_1/thumbnail?v=1"))
            assertNull(unlock("$origin/api/mobile/caps/other/thumbnail"))
            assertNull(unlock("$origin/api/mobile/caps/cap_1"))
            assertNull(unlock("$origin/api/desktop/caps/cap_1/thumbnail"))
            assertEquals(
                emptyMap<String, String>(),
                api.mediaHeaders("https://s3.amazonaws.com/api/mobile/caps/cap_1/thumbnail"),
            )
            assertEquals(
                "Bearer ${testCredentials.apiKey}",
                api.mediaHeaders("$origin/api/mobile/caps/cap_1/thumbnail")["Authorization"],
            )
            assertEquals(
                mapOf("Authorization" to "Bearer ${testCredentials.apiKey}"),
                api.mediaHeaders("$origin/avatars/user_1.png"),
            )
        }
    }

    @Test
    fun unlockTravelsOnlyWithThatCapsPlaylists() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val origin = server.environment.baseUrl
            api.unlockCap(CapId.parse("cap_1")!!, password = "pw")
            fun unlock(url: String) = api.mediaHeaders(url)["X-Cap-Video-Access"]
            assertEquals(
                "sealed-token",
                unlock("$origin/api/playlist?videoId=cap_1&videoType=segments-master"),
            )
            assertEquals(
                "sealed-token",
                unlock("$origin/api/playlist?videoId=cap_1&videoType=segments-video"),
            )
            assertNull(unlock("$origin/api/playlist?videoId=other&videoType=segments-master"))
            assertNull(unlock("$origin/api/playlist?videoType=segments-master"))
            assertNull(unlock("$origin/api/playlists?videoId=cap_1"))
            assertNull(unlock("$origin/other/api/playlist?videoId=cap_1"))
            assertEquals(
                emptyMap<String, String>(),
                api.mediaHeaders("https://s3.amazonaws.com/api/playlist?videoId=cap_1"),
            )
        }
    }

    @Test
    fun expiredUnlocksAreDropped() = runTest {
        LoopbackServer {
            Reply(200, """{"accessToken":"t","expiresAt":"2001-01-01T00:00:00.000Z"}""")
        }
            .use { server ->
                val api = server.api()
                api.unlockCap(CapId.parse("abc")!!, password = "pw")
                assertFalse(api.hasVideoAccess(CapId.parse("abc")!!))
            }
    }

    @Test
    fun accessStatusFallsBackToUnknown() = runTest {
        LoopbackServer { Reply(200, """{"status":"sign_in_required"}""") }
            .use { server ->
                assertEquals(CapAccessStatus.UNKNOWN, server.api().capAccess(CapId.parse("abc")!!))
            }
    }

    @Test
    fun rejectsUnusableUnlockTokens() = runTest {
        val tokens = listOf("", "x".repeat(4097))
        LoopbackServer {
            val token = tokens[it.path.split('/')[4].removePrefix("cap").toInt()]
            Reply(200, """{"accessToken":"$token","expiresAt":"2099-01-01T00:00:00.000Z"}""")
        }
            .use { server ->
                val api = server.api()
                for (index in tokens.indices) {
                    val id = CapId.parse("cap$index")!!
                    assertEquals(CapApiError.InvalidResponse, failure { api.unlockCap(id, "pw") })
                    assertFalse(api.hasVideoAccess(id))
                }
            }
    }

    @Test
    fun sessionAndAccountRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            api.revokeSession()
            val bootstrap = api.setActiveOrganization("org_2")
            api.requestAccountDeletion()
            api.blockUser("user_9")
            assertEquals("org_1", bootstrap.user.activeOrganizationId)
            server.assertShapes(
                Shape("POST", "/api/mobile/session/revoke"),
                Shape(
                    "PATCH",
                    "/api/mobile/user/active-organization",
                    """{"organizationId":"org_2"}""",
                ),
                Shape("POST", "/api/mobile/user/account-deletion", """{"confirmation":"DELETE"}"""),
                Shape("POST", "/api/mobile/user/blocks", """{"userId":"user_9"}"""),
            )
        }
    }

    @Test
    fun imageUploadsSendBase64JSON() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val image = EncodedImage(byteArrayOf(-1, -40, -1, 0, 62), "image/jpeg", "image.jpg")
            val payload =
                """{"data":"/9j/AD4=","contentType":"image/jpeg","fileName":"image.jpg"}"""
            assertEquals("user_123", api.updateProfileImage(image).id)
            assertEquals("user_123", api.removeProfileImage().id)
            assertEquals("org_123", api.updateOrganizationIcon(image).id)
            assertEquals("org_123", api.removeOrganizationIcon().id)
            server.assertShapes(
                Shape("PUT", "/api/mobile/user/profile/image", payload),
                Shape("DELETE", "/api/mobile/user/profile/image"),
                Shape("PUT", "/api/mobile/organization/settings/icon", payload),
                Shape("DELETE", "/api/mobile/organization/settings/icon"),
            )
        }
    }

    @Test
    fun folderAndReportRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            assertEquals(
                FolderColor.BLUE,
                api.createFolder("Product", FolderColor.BLUE, spaceId = null).color,
            )
            api.createFolder("Design", FolderColor.NORMAL, spaceId = "space_1")
            for (reason in ContentReportReason.entries) {
                api.reportCap(id, reason)
            }
            val reasons = listOf("harassment", "hate", "sexual", "violence", "copyright", "other")
            server.assertShapes(
                Shape("POST", "/api/mobile/folders", """{"name":"Product","color":"blue"}"""),
                Shape(
                    "POST",
                    "/api/mobile/folders",
                    """{"name":"Design","color":"normal","spaceId":"space_1"}""",
                ),
                *reasons
                    .map { Shape("POST", "/api/mobile/caps/cap_1/report", """{"reason":"$it"}""") }
                    .toTypedArray(),
            )
        }
    }

    @Test
    fun userAndOrganisationRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            assertEquals("Richie", api.updateProfile(name = "Richie", lastName = "McIlroy").name)
            assertFalse(api.notificationPreferences().replies)
            api.setNotification(NotificationPreferences.Kind.ANONYMOUS_VIEWS, enabled = false)
            val organization = api.organizationSettings()
            assertEquals("Cap", organization.name)
            assertTrue(organization.allowPublicLinkOverride)
            api.updateOrganizationSettings(name = "Cap", allowedEmailDomain = "cap.so")
            assertTrue(api.plan().upgraded)
            server.assertShapes(
                Shape(
                    "PATCH",
                    "/api/mobile/user/profile",
                    """{"name":"Richie","lastName":"McIlroy"}""",
                ),
                Shape("GET", "/api/mobile/user/notification-preferences"),
                Shape(
                    "PATCH",
                    "/api/mobile/user/notification-preferences",
                    """{"anonymousViews":false}""",
                ),
                Shape("GET", "/api/mobile/organization/settings"),
                Shape(
                    "PATCH",
                    "/api/mobile/organization/settings",
                    """{"name":"Cap","allowedEmailDomain":"cap.so"}""",
                ),
                Shape("GET", "/api/desktop/plan"),
            )
        }
    }

    @Test
    fun capRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            assertEquals(1, api.listCaps(folderId = "folder_1", page = 3).page)
            assertEquals("cap_1", api.cap(id).cap.id)
            assertEquals(CapAccessStatus.GRANTED, api.capAccess(id))
            api.trackView(id, sessionId = "session_1")
            assertEquals("Demo", api.updateTitle(id, title = "Renamed").title)
            api.updatePassword(id, password = "hunter2")
            assertEquals(PlaybackKind.HLS, api.playback(id).kind)
            assertEquals("Demo.mp4", api.download(id).fileName)
            assertFalse(api.capAnalytics(id, AnalyticsRange.DAY).available)
            api.organizationAnalytics(AnalyticsRange.LIFETIME)
            api.organizationAnalytics(AnalyticsRange.MONTH, spaceId = "space_1")
            assertEquals("cap_9", api.importLoom("https://www.loom.com/share/abc").id)
            api.deleteCap(id)
            server.assertShapes(
                Shape("GET", "/api/mobile/caps", query = "folderId=folder_1&page=3&limit=30"),
                Shape("GET", "/api/mobile/caps/cap_1"),
                Shape("GET", "/api/mobile/caps/cap_1/access"),
                Shape("POST", "/api/mobile/caps/cap_1/views", """{"sessionId":"session_1"}"""),
                Shape("PATCH", "/api/mobile/caps/cap_1/title", """{"title":"Renamed"}"""),
                Shape("PATCH", "/api/mobile/caps/cap_1/password", """{"password":"hunter2"}"""),
                Shape("GET", "/api/mobile/caps/cap_1/playback"),
                Shape("GET", "/api/mobile/caps/cap_1/download"),
                Shape("GET", "/api/mobile/caps/cap_1/analytics", query = "range=24h"),
                Shape("GET", "/api/mobile/analytics", query = "range=lifetime"),
                Shape("GET", "/api/mobile/analytics", query = "range=30d&spaceId=space_1"),
                Shape(
                    "POST",
                    "/api/mobile/imports/loom",
                    """{"loomUrl":"https://www.loom.com/share/abc"}""",
                ),
                Shape("DELETE", "/api/mobile/caps/cap_1"),
            )
        }
    }

    @Test
    fun commentRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            assertEquals(
                CommentKind.EMOJI,
                api.createReaction(id, emoji = "🔥", timestamp = 12.5).type,
            )
            api.createComment(id, content = "Reply", timestamp = 3.0, parentCommentId = "c_1")
            api.deleteComment("c/1")
            assertEquals(
                CapApiError.BadRequest,
                failure { api.createComment(id, "Hi", Double.NaN) },
            )
            assertEquals(
                CapApiError.BadRequest,
                failure { api.createReaction(id, "🔥", Double.POSITIVE_INFINITY) },
            )
            server.assertShapes(
                Shape(
                    "POST",
                    "/api/mobile/caps/cap_1/reactions",
                    """{"content":"🔥","timestamp":12.5}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/caps/cap_1/comments",
                    """{"content":"Reply","timestamp":3.0,"parentCommentId":"c_1"}""",
                ),
                Shape("DELETE", "/api/mobile/comments/c%2F1"),
            )
        }
    }

    @Test
    fun uploadRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            val full =
                UploadRequest(
                    organizationId = "org_1",
                    folderId = "folder_1",
                    fileName = "clip.mp4",
                    contentType = "video/mp4",
                    contentLength = 5_000_000_000,
                    durationSeconds = 12.5,
                    width = 1920,
                    height = 1080,
                    fps = 29.97,
                )
            val created = api.createUpload(full)
            assertEquals(
                UploadTarget.Put("https://r2.example.com/x", mapOf("Content-Type" to "video/mp4")),
                created.upload,
            )
            api.createUpload(
                full.copy(
                    organizationId = null,
                    folderId = null,
                    contentLength = null,
                    durationSeconds = null,
                    width = null,
                    height = null,
                    fps = null,
                )
            )
            api.updateUploadProgress(id, uploaded = 2_500_000_000, total = 5_000_000_000)
            api.completeUpload(
                id,
                rawFileKey = "user_123/cap_1/raw-upload.mp4",
                contentLength = 5_000_000_000,
            )
            api.completeUpload(
                id,
                rawFileKey = "user_123/cap_1/raw-upload.mp4",
                contentLength = null,
            )
            assertEquals(
                CapApiError.BadRequest,
                failure { api.createUpload(full.copy(durationSeconds = Double.NaN)) },
            )
            server.assertShapes(
                Shape(
                    "POST",
                    "/api/mobile/uploads",
                    """{"organizationId":"org_1","folderId":"folder_1","fileName":"clip.mp4","contentType":"video/mp4","contentLength":5000000000,"durationSeconds":12.5,"width":1920,"height":1080,"fps":29.97}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/uploads",
                    """{"fileName":"clip.mp4","contentType":"video/mp4"}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/uploads/cap_1/progress",
                    """{"uploaded":2500000000,"total":5000000000}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/uploads/cap_1/complete",
                    """{"rawFileKey":"user_123/cap_1/raw-upload.mp4","contentLength":5000000000}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/uploads/cap_1/complete",
                    """{"rawFileKey":"user_123/cap_1/raw-upload.mp4"}""",
                ),
            )
        }
    }

    @Test
    fun recordingRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            val created =
                api.createRecording(
                    "Recording.mp4",
                    1080,
                    1920,
                    30,
                    organizationId = "org_1",
                    folderId = null,
                )
            assertEquals(RecordingCreated("cap_9", "https://cap.so/s/cap_9"), created)
            api.createRecording(
                "Recording.mp4",
                1080,
                1920,
                30,
                organizationId = null,
                folderId = "folder_1",
            )
            val subpaths = listOf("segments/video/init.mp4", "segments/video/segment_001.m4s")
            val targets = api.recordingUploadTargets(id, subpaths)
            assertEquals(
                mapOf(subpaths[0] to UploadTarget.Put("https://r2.example.com/init", emptyMap())),
                targets,
            )
            val segment = RecordingCompletion.Segment(index = 1, duration = 2.0)
            api.completeRecording(id, RecordingCompletion(2.0, 4096, listOf(segment), emptyList()))
            server.assertShapes(
                Shape(
                    "POST",
                    "/api/mobile/recordings",
                    """{"organizationId":"org_1","fileName":"Recording.mp4","width":1080,"height":1920,"fps":30}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/recordings",
                    """{"folderId":"folder_1","fileName":"Recording.mp4","width":1080,"height":1920,"fps":30}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/recordings/cap_1/segments/targets",
                    """{"subpaths":["segments/video/init.mp4","segments/video/segment_001.m4s"]}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/recordings/cap_1/complete",
                    """{"durationSeconds":2.0,"totalBytes":4096,"videoSegments":[{"index":1,"duration":2.0}],"audioSegments":[]}""",
                ),
            )
        }
    }

    @Test
    fun everySignedInRequestCarriesTheBearerAndOnlyViewerRequestsTheUnlock() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            api.unlockCap(id, password = "pw")
            api.cap(id)
            api.capAccess(id)
            api.trackView(id, sessionId = "s")
            api.reportCap(id, ContentReportReason.OTHER)
            api.playback(id)
            api.download(id)
            api.createComment(id, content = "Hi", timestamp = null)
            api.createReaction(id, emoji = "👍", timestamp = null)
            api.updateSharing(id, isPublic = true)
            api.updateTitle(id, title = "T")
            api.updatePassword(id, password = null)
            api.capAnalytics(id, AnalyticsRange.WEEK)
            api.updateUploadProgress(id, uploaded = 1, total = 2)
            api.editState(id)
            api.saveEdit(id, EditTimeline(60.0))
            api.restoreOriginal(id)
            api.deleteCap(id)
            val requests = server.requests
            assertTrue(
                requests.all { it.header("Authorization") == "Bearer ${testCredentials.apiKey}" }
            )
            assertTrue(requests.all { it.header("User-Agent") == TEST_USER_AGENT })
            assertEquals(
                listOf(
                    "cap_1",
                    "access",
                    "views",
                    "report",
                    "playback",
                    "download",
                    "comments",
                    "reactions",
                ),
                requests
                    .filter { it.header("X-Cap-Video-Access") == "sealed-token" }
                    .map { it.path.substringAfterLast('/') },
            )
        }
    }

    @Test
    fun anUnsuccessfulAcknowledgementIsAnInvalidResponse() = runTest {
        LoopbackServer { Reply(200, """{"success":false}""") }
            .use { server ->
                assertEquals(CapApiError.InvalidResponse, failure { server.api().revokeSession() })
                assertEquals(
                    CapApiError.InvalidResponse,
                    failure { server.api().deleteComment("c_1") },
                )
            }
    }

    @Test
    fun editRequestsMatchTheContract() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            assertEquals(
                CapEditState(CapEditState.Status.AVAILABLE, 61.2, hasEdits = true),
                api.editState(id),
            )
            api.saveEdit(id, EditTimeline(12.5).splitting(atOutput = 2.5)!!.deleting(clipAt = 0)!!)
            val cut = EditTimeline(60.0).splitting(10.0)!!.splitting(30.0)!!.deleting(1)!!
            api.saveEdit(id, cut.trimmingEnd(clipAt = 1, end = 45.125))
            api.saveEdit(id, EditTimeline(60.0).splitting(atOutput = 20.0)!!)
            api.restoreOriginal(id)
            server.assertShapes(
                Shape("GET", "/api/mobile/caps/cap_1/edit"),
                Shape(
                    "POST",
                    "/api/mobile/caps/cap_1/edit",
                    """{"sourceDuration":12.5,"keepRanges":[{"start":2.5,"end":12.5}]}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/caps/cap_1/edit",
                    """{"sourceDuration":60.0,"keepRanges":[{"start":0.0,"end":10.0},{"start":30.0,"end":45.125}]}""",
                ),
                Shape(
                    "POST",
                    "/api/mobile/caps/cap_1/edit",
                    """{"sourceDuration":60.0,"keepRanges":[{"start":0.0,"end":20.0},{"start":20.0,"end":60.0}]}""",
                ),
                Shape("POST", "/api/mobile/caps/cap_1/edit/restore"),
            )
            assertEquals(
                listOf("sourceDuration", "keepRanges"),
                server.requests[1].json.keys.toList(),
            )
        }
    }

    @Test
    fun anEditWithNothingToKeepOrANumberJSONCannotCarryIsNeverSent() = runTest {
        LoopbackServer(::cannedReply).use { server ->
            val api = server.api()
            val id = CapId.parse("cap_1")!!
            assertEquals(CapApiError.BadRequest, failure { api.saveEdit(id, EditTimeline(0.0)) })
            assertEquals(
                CapApiError.BadRequest,
                failure { api.saveEdit(id, EditTimeline(30.0, emptyList())) },
            )
            assertEquals(
                CapApiError.BadRequest,
                failure { api.saveEdit(id, EditTimeline(Double.POSITIVE_INFINITY)) },
            )
            assertEquals(emptyList<RecordedRequest>(), server.requests)
        }
    }

    @Test
    fun editStateReadsStatusesItDoesNotKnowAsNotEditable() = runTest {
        val bodies =
            mapOf(
                "/api/mobile/caps/later/edit" to
                    """{"status":"later","duration":1,"hasEdits":false,"extra":true}""",
                "/api/mobile/caps/pro/edit" to
                    """{"status":"pro_required","duration":0,"hasEdits":false}""",
                "/api/mobile/caps/text/edit" to
                    """{"status":"busy","duration":"61.2","hasEdits":true}""",
                "/api/mobile/caps/short/edit" to """{"status":"busy","duration":61.2}""",
            )
        LoopbackServer { Reply(200, bodies.getValue(it.path)) }
            .use { server ->
                val api = server.api()
                assertEquals(
                    CapEditState(CapEditState.Status.NOT_EDITABLE, 1.0, hasEdits = false),
                    api.editState(CapId.parse("later")!!),
                )
                assertEquals(
                    CapEditState(CapEditState.Status.PRO_REQUIRED, 0.0, hasEdits = false),
                    api.editState(CapId.parse("pro")!!),
                )
                for (id in listOf("text", "short")) {
                    assertEquals(
                        id,
                        CapApiError.InvalidResponse,
                        failure { api.editState(CapId.parse(id)!!) },
                    )
                }
            }
    }

    @Test
    fun editFailuresKeepTheirStatusAndAreNotSentTwice() = runTest {
        val status = AtomicInteger()
        LoopbackServer { Reply(status.get(), "{}") }
            .use { server ->
                val api = server.api()
                val id = CapId.parse("cap_1")!!
                val statuses = listOf(400, 403, 404, 409, 429, 500)
                for (code in statuses) {
                    status.set(code)
                    val expected = CapApiError.from(code)
                    assertEquals(expected, failure { api.editState(id) })
                    assertEquals(expected, failure { api.saveEdit(id, EditTimeline(60.0)) })
                    assertEquals(expected, failure { api.restoreOriginal(id) })
                }
                assertEquals(CapApiError.Conflict, CapApiError.from(409))
                assertEquals(statuses.size * 3, server.requests.size)
            }
    }

    @Test
    fun anEditThatIsNotAcknowledgedIsAnInvalidResponse() = runTest {
        LoopbackServer {
            Reply(200, if (it.path.endsWith("/restore")) "" else """{"success":false}""")
        }
            .use { server ->
                val api = server.api()
                val id = CapId.parse("cap_1")!!
                assertEquals(
                    CapApiError.InvalidResponse,
                    failure { api.saveEdit(id, EditTimeline(60.0)) },
                )
                assertEquals(CapApiError.InvalidResponse, failure { api.restoreOriginal(id) })
                assertEquals(2, server.requests.size)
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

internal class Shape(
    val method: String,
    val path: String,
    val body: String? = null,
    val query: String? = null,
)

internal fun LoopbackServer.assertShapes(vararg expected: Shape) {
    val actual = requests
    assertEquals(
        expected.map { "${it.method} ${it.path}?${it.query.orEmpty()}" },
        actual.map { "${it.method} ${it.path}?${it.query.orEmpty()}" },
    )
    for ((shape, request) in expected.zip(actual)) {
        val label = "${shape.method} ${shape.path}"
        if (shape.body == null) {
            assertEquals(label, "", request.body)
            assertNull(label, request.header("Content-Type"))
        } else {
            assertEquals(label, json(shape.body), request.json)
            assertEquals(label, "application/json", request.header("Content-Type"))
        }
    }
}

internal fun json(text: String): JsonObject = CapJson.json.parseToJsonElement(text).jsonObject

private fun productionApi(credentials: CredentialSnapshot? = testCredentials) =
    CapApi(CapEnvironment.PRODUCTION, TEST_USER_AGENT, { credentials })

private const val USER_JSON =
    """{"id":"user_123","name":"Richie","lastName":null,"email":"r@cap.so","imageUrl":null,"activeOrganizationId":"org_1"}"""

private const val CAP_JSON =
    """{"id":"cap_1","shareUrl":"https://cap.so/s/cap_1","title":"Demo","createdAt":"2026-11-01T00:00:00.000Z","updatedAt":"2026-11-01T00:00:00.000Z","ownerName":"Owner","durationSeconds":null,"thumbnailUrl":null,"folderId":null,"public":true,"protected":false,"viewCount":0,"commentCount":0,"reactionCount":0,"upload":null}"""

private const val COMMENT_JSON =
    """{"id":"c","videoId":"cap_1","type":"emoji","content":"👍","timestamp":null,"parentCommentId":null,"createdAt":"2026-10-28T11:00:00.000Z","updatedAt":"2026-10-28T11:00:00.000Z","author":{"id":"u","name":null,"imageUrl":null}}"""

private const val SETTINGS_JSON =
    """{"id":"org_123","name":"Cap","role":"admin","canManage":true,"iconUrl":null,"allowedEmailDomain":"cap.so","allowPublicLinkOverride":true,"customDomain":null,"domainVerified":false}"""

private fun cannedReply(request: RecordedRequest): Reply {
    val path = request.path.removePrefix("/api/mobile/")
    val body =
        when {
            path == "session/config" ->
                """{"appleAuthAvailable":true,"googleAuthAvailable":false,"workosAuthAvailable":true}"""
            path == "session/email/verify" ->
                """{"type":"api_key","apiKey":"${testCredentials.apiKey}","userId":"user_123"}"""
            path == "bootstrap" || path == "user/active-organization" ->
                """{"user":$USER_JSON,"organizations":[],"activeOrganizationId":"org_1","rootFolders":[]}"""
            path.startsWith("user/profile") -> USER_JSON
            path == "user/notification-preferences" ->
                """{"comments":true,"replies":false,"views":true,"anonymousViews":true,"reactions":true}"""
            path == "caps" ->
                """{"folders":[],"caps":[$CAP_JSON],"page":1,"limit":30,"total":1,"hasMore":false}"""
            path == "folders" ->
                """{"id":"folder_9","name":"Product","color":"blue","parentId":null,"videoCount":0}"""
            path == "caps/cap_1" && request.method == "GET" ->
                """{"cap":$CAP_JSON,"summary":null,"chapters":[],"transcriptionStatus":null,"comments":[],"shareUrl":"https://cap.so/s/cap_1"}"""
            path.endsWith("/access") -> """{"status":"granted"}"""
            path.endsWith("/edit") && request.method == "GET" ->
                """{"status":"available","duration":61.2,"hasEdits":true}"""
            path.endsWith("/unlock") ->
                """{"accessToken":"sealed-token","expiresAt":"2099-01-01T00:00:00.000Z"}"""
            path.endsWith("/sharing/audience") ->
                """{"hasOrganizationRestriction":true,"canOpenToAnyone":true}"""
            path.endsWith("/sharing") || path.endsWith("/title") || path.endsWith("/password") ->
                CAP_JSON
            path.endsWith("/playback") ->
                """{"kind":"hls","url":"https://cap.so/api/playlist?videoId=cap_1","transcriptUrl":null}"""
            path.endsWith("/download") ->
                """{"fileName":"Demo.mp4","url":"https://s3.example.com/x"}"""
            path.endsWith("analytics") -> """{"available":false,"data":null}"""
            path.startsWith("organization/settings") -> SETTINGS_JSON
            path == "imports/loom" || path == "recordings" ->
                """{"id":"cap_9","shareUrl":"https://cap.so/s/cap_9"}"""
            path.endsWith("/comments") || path.endsWith("/reactions") -> COMMENT_JSON
            path == "uploads" ->
                """{"id":"cap_9","shareUrl":"https://cap.so/s/cap_9","rawFileKey":"user_123/cap_9/raw-upload.mp4","upload":{"type":"put","url":"https://r2.example.com/x","headers":{"Content-Type":"video/mp4"}}}"""
            path.endsWith("/segments/targets") ->
                """{"uploads":{"segments/video/init.mp4":{"type":"put","url":"https://r2.example.com/init","headers":{}}}}"""
            request.path == "/api/desktop/plan" ->
                """{"upgraded":true,"stripeSubscriptionStatus":"active"}"""
            else -> """{"success":true}"""
        }
    return Reply(200, body)
}
