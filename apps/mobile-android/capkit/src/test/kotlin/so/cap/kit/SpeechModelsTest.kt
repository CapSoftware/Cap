package so.cap.kit

import com.sun.net.httpserver.HttpExchange
import com.sun.net.httpserver.HttpServer
import java.io.File
import java.net.InetSocketAddress
import java.security.MessageDigest
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import kotlin.random.Random
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class SpeechModelsTest {
    @get:Rule val folder = TemporaryFolder()

    private val content = Random(7).nextBytes(700_000)
    private val client = OkHttpClient()
    private lateinit var directory: File
    private lateinit var store: ModelStore
    private val servers = mutableListOf<ModelServer>()

    private class ModelServer(private val handler: (HttpExchange) -> Unit) : AutoCloseable {
        private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        val ranges = CopyOnWriteArrayList<String?>()

        val url: String
            get() = "http://127.0.0.1:${server.address.port}/model.bin"

        init {
            server.createContext("/") { exchange ->
                ranges += exchange.requestHeaders.getFirst("Range")
                handler(exchange)
            }
            server.executor = java.util.concurrent.Executors.newCachedThreadPool()
            server.start()
        }

        override fun close() = server.stop(0)
    }

    @Before
    fun setUp() {
        directory = folder.newFolder("models")
        store = ModelStore(directory, client)
    }

    @After
    fun tearDown() {
        servers.forEach { it.close() }
    }

    private fun serve(handler: (HttpExchange) -> Unit): ModelServer =
        ModelServer(handler).also { servers += it }

    private fun model(server: ModelServer, bytes: ByteArray = content): SpeechModel =
        SpeechModel("tiny.en-q5_1", server.url, bytes.size.toLong(), sha256(bytes))

    private fun sha256(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    private fun HttpExchange.send(
        status: Int,
        body: ByteArray,
        vararg headers: Pair<String, String>,
    ) {
        headers.forEach { (name, value) -> responseHeaders.add(name, value) }
        sendResponseHeaders(status, if (body.isEmpty()) -1 else body.size.toLong())
        responseBody.use { it.write(body) }
    }

    private fun HttpExchange.sendRange(body: ByteArray) {
        val range = requestHeaders.getFirst("Range")
        if (range == null) {
            send(200, body)
            return
        }
        val start = range.removePrefix("bytes=").removeSuffix("-").toInt()
        send(
            206,
            body.copyOfRange(start, body.size),
            "Content-Range" to "bytes $start-${body.size - 1}/${body.size}",
        )
    }

    private fun failure(block: suspend () -> Unit): ModelFailure {
        try {
            runBlocking { block() }
        } catch (exception: ModelDownloadException) {
            return exception.failure
        }
        throw AssertionError("Expected a ModelDownloadException")
    }

    private val part: File
        get() = File(directory, "tiny.en-q5_1.bin.part")

    @Test
    fun downloadsVerifiesAndInstallsTheModel() = runBlocking {
        val server = serve { it.send(200, content) }
        val model = model(server)
        val states = mutableListOf<ModelState>()

        val file = store.download(model) { states += it }

        assertArrayEquals(content, file.readBytes())
        assertEquals(File(directory, "tiny.en-q5_1.bin"), file)
        assertFalse(part.exists())
        assertEquals(listOf<String?>(null), server.ranges.toList())
        assertEquals(ModelState.Downloading(0, content.size.toLong()), states.first())
        assertEquals(
            ModelState.Downloading(content.size.toLong(), content.size.toLong()),
            states[states.size - 3],
        )
        assertEquals(ModelState.Verifying, states[states.size - 2])
        assertEquals(ModelState.Ready(file), states.last())
        assertEquals(file, store.installed(model))
    }

    @Test
    fun aHashMismatchDeletesTheDownloadAndStartsAgainNextTime() {
        val corrupt = content.copyOf().also { it[500] = (it[500] + 1).toByte() }
        val bad = serve { it.send(200, corrupt) }
        val model = model(bad)

        assertEquals(ModelFailure.HASH, failure { store.download(model) })
        assertFalse(part.exists())
        assertNull(store.installed(model))

        val good = serve { it.sendRange(content) }
        val file = runBlocking { store.download(model.copy(url = good.url)) }

        assertArrayEquals(content, file.readBytes())
        assertEquals(listOf<String?>(null), good.ranges.toList())
    }

    @Test
    fun aBrokenDownloadResumesWithARangeRequest() {
        val broken = serve { exchange ->
            exchange.sendResponseHeaders(200, content.size.toLong())
            exchange.responseBody.write(content, 0, 300_000)
            exchange.responseBody.flush()
            exchange.close()
        }
        val model = model(broken)

        assertEquals(ModelFailure.NETWORK, failure { store.download(model) })
        val kept = part.length()
        assertTrue(kept in 1..300_000)
        assertArrayEquals(content.copyOf(kept.toInt()), part.readBytes())

        val resumed = serve { it.sendRange(content) }
        val states = mutableListOf<ModelState>()
        val file = runBlocking { store.download(model.copy(url = resumed.url)) { states += it } }

        assertEquals(listOf<String?>("bytes=$kept-"), resumed.ranges.toList())
        assertEquals(ModelState.Downloading(kept, content.size.toLong()), states.first())
        assertArrayEquals(content, file.readBytes())
    }

    @Test
    fun aServerThatIgnoresTheRangeRestartsTheFile() = runBlocking {
        part.writeBytes(ByteArray(200_000) { 0x55 })
        val server = serve { it.send(200, content) }

        val file = store.download(model(server))

        assertEquals(listOf<String?>("bytes=200000-"), server.ranges.toList())
        assertArrayEquals(content, file.readBytes())
    }

    @Test
    fun aResumeFromTheWrongOffsetIsRejected() {
        part.writeBytes(content.copyOf(200_000))
        val server = serve {
            it.send(206, content, "Content-Range" to "bytes 0-${content.size - 1}/${content.size}")
        }

        assertEquals(ModelFailure.SERVER, failure { store.download(model(server)) })
        assertFalse(part.exists())
    }

    @Test
    fun aBodyLargerThanTheModelIsRejected() {
        val server = serve { it.send(200, content + ByteArray(10)) }

        assertEquals(ModelFailure.SIZE, failure { store.download(model(server)) })
        assertFalse(part.exists())
        assertNull(store.installed(model(server)))
    }

    @Test
    fun aDownloadThatCannotBeKeptIsNotCalledABrokenConnection() {
        val server = serve { it.sendRange(content) }
        assertTrue(part.mkdir())

        assertEquals(ModelFailure.STORAGE, failure { store.download(model(server)) })
        assertNull(store.installed(model(server)))
    }

    @Test
    fun aServerErrorInstallsNothing() {
        val server = serve { it.send(404, "missing".encodeToByteArray()) }

        assertEquals(ModelFailure.SERVER, failure { store.download(model(server)) })
        assertNull(store.installed(model(server)))
    }

    @Test
    fun anInstalledModelIsReusedVerifiedAndDeleted() = runBlocking {
        val server = serve { it.send(200, content) }
        val model = model(server)
        val file = store.download(model)

        assertEquals(file, store.download(model))
        assertEquals(1, server.ranges.size)
        assertEquals(file, store.verified(model))

        val installed = file.lastModified()
        file.writeBytes(content.copyOf().also { it[0] = (it[0] + 1).toByte() })
        // Two writes this close together can carry the same time.
        file.setLastModified(installed + 1_000)
        assertNull(store.verified(model))
        assertFalse(file.exists())

        store.download(model)
        store.delete(model)
        assertNull(store.installed(model))
        assertFalse(part.exists())
    }

    @Test
    fun cancellingADownloadKeepsThePartForResume() = runBlocking {
        val release = CountDownLatch(1)
        val server = serve { exchange ->
            exchange.sendResponseHeaders(200, content.size.toLong())
            exchange.responseBody.write(content, 0, 400_000)
            exchange.responseBody.flush()
            release.await()
            exchange.close()
        }
        val started = CompletableDeferred<Unit>()
        val download =
            async(Dispatchers.Default) {
                store.download(model(server)) {
                    if (it is ModelState.Downloading && it.received > 0) started.complete(Unit)
                }
            }

        started.await()
        download.cancel()
        try {
            download.await()
            fail("The download should have been cancelled")
        } catch (_: CancellationException) {}
        release.countDown()

        assertTrue(part.length() > 0)
        assertNull(store.installed(model(server)))
    }

    @Test
    fun theCatalogueDownloadsOverHttpsFromAPinnedRevision() {
        val url = SpeechCatalogue.TINY_EN.url

        assertTrue(
            url.matches(
                Regex("https://huggingface\\.co/[^/]+/[^/]+/resolve/[0-9a-f]{40}/[^/]+\\.bin")
            )
        )
        assertEquals("ggml-tiny.en-q5_1.bin", SpeechCatalogue.TINY_EN.fileName)
    }

    @Test(expected = IllegalArgumentException::class)
    fun aModelIdCannotLeaveTheModelDirectory() {
        SpeechModel("../tiny", "https://example.com/model.bin", 1, "0".repeat(64))
    }
}
