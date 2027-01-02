package so.cap.mobile.app

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.util.zip.GZIPOutputStream
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.Request
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment
import so.cap.kit.CapId
import so.cap.kit.CredentialSnapshot

class ImageRequestInterceptorTest {
    @get:Rule val temporaryFolder = TemporaryFolder()

    private val image = ByteArray(64) { it.toByte() }
    private val signedIn = CredentialSnapshot("cap-api-key", "user_richie")
    private val servers = mutableListOf<LoopbackServer>()
    private lateinit var certificate: LoopbackCertificate

    @Before
    fun createCertificate() {
        certificate = LoopbackCertificate(temporaryFolder.root)
    }

    @After
    fun closeServers() {
        servers.forEach(LoopbackServer::close)
    }

    private fun http(handler: (RecordedRequest) -> Reply = { Reply(body = image) }) =
        LoopbackServer.http(handler).also(servers::add)

    private fun https(handler: (RecordedRequest) -> Reply = { Reply(body = image) }) =
        LoopbackServer.https(certificate, handler).also(servers::add)

    private fun environment(cap: LoopbackServer) =
        checkNotNull(CapEnvironment.parse(cap.origin, allowInsecureLocalhost = true))

    private fun api(cap: LoopbackServer) =
        CapApi(environment(cap), "Cap-Android/test", credentials = { signedIn })

    private fun client(
        cap: LoopbackServer,
        maxDownloadBytes: Long = ImageRequestInterceptor.MAX_DOWNLOAD_BYTES,
        api: CapApi = api(cap),
    ): OkHttpClient {
        return imageHttpClient(
                OkHttpClient(),
                ImageRequestInterceptor(environment(cap), maxDownloadBytes, api::mediaHeaders),
            )
            .newBuilder()
            .sslSocketFactory(certificate.context.socketFactory, certificate.trustManager)
            .build()
    }

    private fun get(client: OkHttpClient, url: String, videoAccess: String? = null): ByteArray {
        val request = Request.Builder().url(url)
        if (videoAccess != null) request.header("X-Cap-Video-Access", videoAccess)
        return client.newCall(request.build()).execute().use { response ->
            assertEquals(200, response.code)
            response.body.bytes()
        }
    }

    @Test
    fun aRequestToTheCapOriginCarriesTheBearerHeaderAndAsksForImages() {
        val cap = http()

        val body = get(client(cap), "${cap.origin}/api/mobile/caps/abc/thumbnail")

        assertTrue(image.contentEquals(body))
        val request = cap.requests.single()
        assertEquals("/api/mobile/caps/abc/thumbnail", request.path)
        assertEquals("Bearer cap-api-key", request.headers["authorization"])
        assertEquals("image/*", request.headers["accept"])
    }

    @Test
    fun aThumbnailOfAnUnlockedCapCarriesItsVideoAccessToken() = runBlocking {
        val cap = http { request ->
            if (request.path.endsWith("/unlock")) {
                Reply(
                    headers = mapOf("Content-Type" to "application/json"),
                    body =
                        """{"accessToken":"unlocked-token","expiresAt":"2099-01-01T00:00:00Z"}"""
                            .toByteArray(),
                )
            } else {
                Reply(body = image)
            }
        }
        val api = api(cap)
        api.unlockCap(checkNotNull(CapId.parse("cap_locked")), "secret")

        get(client(cap, api = api), "${cap.origin}/api/mobile/caps/cap_locked/thumbnail")

        val request = cap.requests.last()
        assertEquals("Bearer cap-api-key", request.headers["authorization"])
        assertEquals("unlocked-token", request.headers["x-cap-video-access"])
    }

    @Test
    fun aRequestToANonCapHostCarriesNoAuthorizationHeader() {
        val cap = http()
        val storage = https()

        get(client(cap), "${storage.origin}/avatar.png", videoAccess = "unlocked")

        val request = storage.requests.single()
        assertFalse("authorization" in request.headers)
        assertFalse("x-cap-video-access" in request.headers)
        assertEquals("image/*", request.headers["accept"])
        assertTrue(cap.requests.isEmpty())
    }

    @Test
    fun bothAuthHeadersAreStrippedOnACrossOriginRedirect() {
        val storage = https()
        val cap = http {
            Reply(status = 302, headers = mapOf("Location" to "${storage.origin}/signed.jpg"))
        }

        val body =
            get(
                client(cap),
                "${cap.origin}/api/mobile/caps/abc/thumbnail",
                videoAccess = "unlocked",
            )

        assertTrue(image.contentEquals(body))
        val first = cap.requests.single()
        assertEquals("Bearer cap-api-key", first.headers["authorization"])
        assertEquals("unlocked", first.headers["x-cap-video-access"])
        val redirected = storage.requests.single()
        assertEquals("/signed.jpg", redirected.path)
        assertFalse("authorization" in redirected.headers)
        assertFalse("x-cap-video-access" in redirected.headers)
    }

    @Test
    fun aSameOriginRedirectKeepsBothAuthHeaders() {
        val cap = http { request ->
            if (request.path == "/first") {
                Reply(status = 302, headers = mapOf("Location" to "/second"))
            } else {
                Reply(body = image)
            }
        }

        get(client(cap), "${cap.origin}/first", videoAccess = "unlocked")

        assertEquals(listOf("/first", "/second"), cap.requests.map { it.path })
        val second = cap.requests.last()
        assertEquals("Bearer cap-api-key", second.headers["authorization"])
        assertEquals("unlocked", second.headers["x-cap-video-access"])
    }

    @Test
    fun aRedirectToAnInsecureHostIsRefused() {
        val insecure = http()
        val cap = http {
            Reply(status = 302, headers = mapOf("Location" to "${insecure.origin}/image.jpg"))
        }

        assertThrows(IOException::class.java) { get(client(cap), "${cap.origin}/thumbnail") }

        assertEquals(1, cap.requests.size)
        assertTrue(insecure.requests.isEmpty())
    }

    @Test
    fun anInsecureRequestToANonCapHostIsRefused() {
        val cap = http()
        val insecure = http()

        assertThrows(IOException::class.java) { get(client(cap), "${insecure.origin}/image.jpg") }

        assertTrue(insecure.requests.isEmpty())
    }

    @Test
    fun aDeclaredLengthOverTheLimitFails() {
        val cap = http()

        assertThrows(IOException::class.java) {
            get(client(cap, maxDownloadBytes = 63), "${cap.origin}/thumbnail")
        }
    }

    @Test
    fun aStreamedBodyOverTheLimitFails() {
        val cap = http { Reply(body = image, declaresLength = false) }

        assertThrows(IOException::class.java) {
            get(client(cap, maxDownloadBytes = 63), "${cap.origin}/thumbnail")
        }
    }

    @Test
    fun aBodyAtTheLimitLoads() {
        val cap = http { Reply(body = image, declaresLength = false) }

        val body = get(client(cap, maxDownloadBytes = 64), "${cap.origin}/thumbnail")

        assertTrue(image.contentEquals(body))
        assertNull(cap.requests.single().headers["x-cap-video-access"])
    }

    @Test
    fun aCompressedBodyThatExpandsOverTheLimitFails() {
        val compressed = gzip(ByteArray(4096))
        val cap = http { Reply(headers = mapOf("Content-Encoding" to "gzip"), body = compressed) }

        assertTrue(compressed.size < 64)
        assertThrows(IOException::class.java) {
            get(client(cap, maxDownloadBytes = 64), "${cap.origin}/thumbnail")
        }
    }

    @Test
    fun aCompressedBodyIsMeasuredExpanded() {
        val compressed = gzip(image)
        val cap = http { Reply(headers = mapOf("Content-Encoding" to "gzip"), body = compressed) }

        val body = get(client(cap, maxDownloadBytes = 64), "${cap.origin}/thumbnail")

        assertTrue(compressed.size > 64)
        assertTrue(image.contentEquals(body))
        assertEquals("gzip", cap.requests.single().headers["accept-encoding"])
    }

    private fun gzip(bytes: ByteArray): ByteArray {
        val output = ByteArrayOutputStream()
        GZIPOutputStream(output).use { it.write(bytes) }
        return output.toByteArray()
    }
}
