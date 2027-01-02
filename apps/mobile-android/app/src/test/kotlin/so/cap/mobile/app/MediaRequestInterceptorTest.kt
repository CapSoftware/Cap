package so.cap.mobile.app

import java.io.IOException
import okhttp3.OkHttpClient
import okhttp3.Request
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapEnvironment

class MediaRequestInterceptorTest {
    @get:Rule val temporaryFolder = TemporaryFolder()

    private val video = ByteArray(32) { it.toByte() }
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

    private fun http(handler: (RecordedRequest) -> Reply = { Reply(body = video) }) =
        LoopbackServer.http(handler).also(servers::add)

    private fun https(handler: (RecordedRequest) -> Reply = { Reply(body = video) }) =
        LoopbackServer.https(certificate, handler).also(servers::add)

    private fun client(
        cap: LoopbackServer,
        headers: (String) -> Map<String, String> = {
            mapOf("Authorization" to "Bearer cap-api-key")
        },
    ): OkHttpClient {
        val environment =
            checkNotNull(CapEnvironment.parse(cap.origin, allowInsecureLocalhost = true))
        return mediaHttpClient(OkHttpClient(), MediaRequestInterceptor(environment, headers))
            .newBuilder()
            .sslSocketFactory(certificate.context.socketFactory, certificate.trustManager)
            .build()
    }

    private fun get(client: OkHttpClient, url: String): ByteArray =
        client
            .newCall(Request.Builder().url(url).header("X-Cap-Video-Access", "unlocked").build())
            .execute()
            .use { response ->
                assertEquals(200, response.code)
                response.body.bytes()
            }

    @Test
    fun videoFromTheCapOriginCarriesTheBearerHeader() {
        val cap = http()

        val body = get(client(cap), "${cap.origin}/media/demo.mp4")

        assertTrue(video.contentEquals(body))
        assertEquals("Bearer cap-api-key", cap.requests.single().headers["authorization"])
    }

    @Test
    fun videoFromAStorageHostCarriesNoAuthHeaders() {
        val cap = http()
        val storage = https()

        get(client(cap), "${storage.origin}/video.mp4")

        val request = storage.requests.single()
        assertFalse("authorization" in request.headers)
        assertFalse("x-cap-video-access" in request.headers)
        assertTrue(cap.requests.isEmpty())
    }

    @Test
    fun aRedirectToAStorageHostDropsTheAuthHeaders() {
        val storage = https()
        val cap = http {
            Reply(status = 302, headers = mapOf("Location" to "${storage.origin}/signed.mp4"))
        }

        val body = get(client(cap), "${cap.origin}/api/mobile/caps/abc/video")

        assertTrue(video.contentEquals(body))
        assertEquals("Bearer cap-api-key", cap.requests.single().headers["authorization"])
        val redirected = storage.requests.single()
        assertEquals("/signed.mp4", redirected.path)
        assertFalse("authorization" in redirected.headers)
        assertFalse("x-cap-video-access" in redirected.headers)
    }

    @Test
    fun aPlaylistFromTheCapOriginCarriesItsHeadersAndItsSegmentsOnStorageDoNot() {
        val storage = https()
        val cap = http { Reply(body = "#EXTM3U\n${storage.origin}/segment_1.m4s\n".toByteArray()) }
        val asked = mutableListOf<String>()
        val client =
            client(cap) { url ->
                asked += url
                mapOf("Authorization" to "Bearer cap-api-key", "X-Cap-Video-Access" to "sealed")
            }
        val playlist = "${cap.origin}/api/playlist?videoId=cap_1&videoType=segments-video"

        client.newCall(Request.Builder().url(playlist).build()).execute().close()
        client
            .newCall(Request.Builder().url("${storage.origin}/segment_1.m4s").build())
            .execute()
            .close()

        assertEquals(listOf(playlist), asked)
        val headers = cap.requests.single().headers
        assertEquals("Bearer cap-api-key", headers["authorization"])
        assertEquals("sealed", headers["x-cap-video-access"])
        val segment = storage.requests.single().headers
        assertFalse("authorization" in segment)
        assertFalse("x-cap-video-access" in segment)
    }

    @Test
    fun aRangeRequestKeepsItsRangeAndOnlyTheCapOriginGetsTheKey() {
        val cap = http()

        client(cap)
            .newCall(
                Request.Builder()
                    .url("${cap.origin}/media/long.mp4")
                    .header("Range", "bytes=10-")
                    .build()
            )
            .execute()
            .close()

        val request = cap.requests.single()
        assertEquals("bytes=10-", request.headers["range"])
        assertEquals("Bearer cap-api-key", request.headers["authorization"])
    }

    @Test
    fun videoFromAnInsecureForeignHostIsRefused() {
        val cap = http()
        val insecure = http()

        assertThrows(IOException::class.java) { get(client(cap), "${insecure.origin}/video.mp4") }

        assertTrue(insecure.requests.isEmpty())
    }

    @Test
    fun aRedirectToAnInsecureForeignHostIsRefused() {
        val insecure = http()
        val cap = http {
            Reply(status = 302, headers = mapOf("Location" to "${insecure.origin}/video.mp4"))
        }

        assertThrows(IOException::class.java) { get(client(cap), "${cap.origin}/video") }

        assertTrue(insecure.requests.isEmpty())
    }
}
