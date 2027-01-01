package so.cap.kit

import com.sun.net.httpserver.HttpServer
import java.io.File
import java.net.InetSocketAddress
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class UploadTransferTest {
    @get:Rule val folder = TemporaryFolder()

    private val hostile =
        mapOf(
            "Content-Type" to "video/mp4",
            "Authorization" to "Bearer leak",
            "Cookie" to "a=b",
            "Host" to "evil.example",
            "Content-Length" to "999",
            "Connection" to "close",
            "Transfer-Encoding" to "chunked",
        )

    private fun staged(): File = folder.newFile("my clip.mp4").apply { writeText("VIDEO") }

    private fun UploadEngine.prepare(file: File, target: UploadTarget) =
        prepareRequest(file, "clip.mp4", "video/mp4", file.length(), target, folder.root)

    @Test
    fun uploadsToEachTargetKindWithOnlyTheHeadersItShould() = runTest {
        StorageServer { Reply(200, headers = mapOf("Set-Cookie" to "sid=1; Path=/")) }
            .use { storage ->
                val engine = storage.engine()
                val file = staged()
                val sent =
                    mapOf(
                        "host" to listOf(storage.authority),
                        "connection" to listOf("Keep-Alive"),
                        "accept-encoding" to listOf("gzip"),
                        "user-agent" to listOf(okhttp3.OkHttp.VERSION.let { "okhttp/$it" }),
                    )

                engine.send(
                    engine.prepare(
                        file,
                        UploadTarget.Put(
                            "${storage.origin}/u/v/raw.mp4?X-Amz-Signature=a%2Fb",
                            hostile,
                        ),
                    )
                )
                val put = storage.requests.single()
                assertEquals("PUT /u/v/raw.mp4?X-Amz-Signature=a%2Fb", put.line)
                assertEquals("VIDEO", put.body)
                assertEquals(
                    sent +
                        mapOf(
                            "content-type" to listOf("video/mp4"),
                            "content-length" to listOf("5"),
                        ),
                    put.headers,
                )

                engine.send(
                    engine.prepare(
                        file,
                        UploadTarget.DriveResumable(
                            "${storage.origin}/upload?upload_id=A-b_c",
                            hostile,
                        ),
                    )
                )
                val drive = storage.requests.last()
                assertEquals("PUT /upload?upload_id=A-b_c", drive.line)
                assertEquals("VIDEO", drive.body)
                assertEquals(
                    sent +
                        mapOf(
                            "content-type" to listOf("video/mp4"),
                            "content-length" to listOf("5"),
                            "content-range" to listOf("bytes 0-4/5"),
                        ),
                    drive.headers,
                )

                val prepared =
                    engine.prepare(
                        file,
                        UploadTarget.S3Post(
                            "${storage.origin}/bucket",
                            mapOf(
                                "key" to "u/v/raw.mp4",
                                "Policy" to "abc",
                                "Authorization" to "x",
                            ),
                        ),
                    )
                engine.send(prepared)
                val post = storage.requests.last()
                val contentType = post.headers.getValue("content-type").single()
                val boundary = contentType.removePrefix("multipart/form-data; boundary=")
                assertEquals("POST /bucket", post.line)
                assertEquals(
                    sent +
                        mapOf(
                            "content-type" to listOf("multipart/form-data; boundary=$boundary"),
                            "content-length" to listOf(prepared.bodyFile.length().toString()),
                        ),
                    post.headers,
                )
                assertEquals(
                    "--$boundary\r\nContent-Disposition: form-data; name=\"Authorization\"\r\n\r\nx\r\n" +
                        "--$boundary\r\nContent-Disposition: form-data; name=\"Policy\"\r\n\r\nabc\r\n" +
                        "--$boundary\r\nContent-Disposition: form-data; name=\"key\"\r\n\r\n" +
                        "u/v/raw.mp4\r\n--$boundary\r\nContent-Disposition: form-data; " +
                        "name=\"file\"; filename=\"clip.mp4\"\r\nContent-Type: video/mp4\r\n\r\n" +
                        "VIDEO\r\n--$boundary--\r\n",
                    post.body,
                )
                assertEquals(3, storage.requests.size)
            }
    }

    @Test
    fun reportsWhatStorageAnswered() = runTest {
        val storage = StorageServer { Reply(it.path.removePrefix("/").toInt()) }
        val engine = storage.engine()
        val file = staged()
        fun target(status: Int) = UploadTarget.Put("${storage.origin}/$status", emptyMap())
        storage.use {
            for (status in listOf(200, 201, 204)) engine.send(engine.prepare(file, target(status)))
            for (status in listOf(301, 308, 400, 403, 404, 412, 500, 503)) {
                assertEquals(
                    UploadError.Rejected(status),
                    transferFailure { engine.send(engine.prepare(file, target(status))) },
                )
            }
        }
        assertEquals(
            UploadError.Transport(CapApiError.Offline),
            transferFailure { engine.send(engine.prepare(file, target(200))) },
        )
    }

    @Test
    fun retriesOnlyWhatStorageMayAcceptLater() = runTest {
        val storage = StorageServer { Reply(it.path.removePrefix("/").toInt()) }
        val engine = storage.engine()
        val file = staged()
        storage.use {
            val retried =
                listOf(400, 403, 404, 408, 412, 429, 500, 503).filter { status ->
                    val target = UploadTarget.Put("${storage.origin}/$status", emptyMap())
                    transferFailure { engine.send(engine.prepare(file, target)) }.isRetryable
                }
            assertEquals(listOf(408, 429, 500, 503), retried)
        }
    }

    @Test
    fun sendsEachUploadOnceWhateverStorageAnswers() = runTest {
        val rejected =
            listOf(
                    Reply(503, headers = mapOf("Retry-After" to "0")),
                    Reply(408),
                    Reply(307, headers = mapOf("Location" to "/elsewhere")),
                    Reply(308, headers = mapOf("Location" to "/elsewhere")),
                    Reply(302, headers = mapOf("Location" to "/elsewhere")),
                    Reply(401, headers = mapOf("WWW-Authenticate" to "Basic realm=\"storage\"")),
                )
                .map { it to UploadError.Rejected(it.status) }
        val failed =
            listOf(
                Reply(407, headers = mapOf("Proxy-Authenticate" to "Basic realm=\"proxy\"")) to
                    UploadError.Transport(CapApiError.InvalidResponse),
                null to UploadError.Transport(CapApiError.Offline),
            )
        for ((reply, expected) in rejected + failed) {
            StorageServer { reply }
                .use { storage ->
                    val engine = storage.engine()
                    val file = folder.newFile()
                    file.writeText("VIDEO")
                    val targets =
                        listOf(
                            UploadTarget.Put("${storage.origin}/x", emptyMap()),
                            UploadTarget.DriveResumable("${storage.origin}/x", emptyMap()),
                            UploadTarget.S3Post("${storage.origin}/x", emptyMap()),
                        )
                    for (target in targets) {
                        assertEquals(
                            expected,
                            transferFailure { engine.send(engine.prepare(file, target)) },
                        )
                    }
                    assertEquals(
                        reply?.status.toString(),
                        listOf("PUT /x", "PUT /x", "POST /x"),
                        storage.requests.map { it.line },
                    )
                }
        }
    }

    @Test
    fun reportsProgressUpToTheWholeBodyForEachTargetKind() = runTest {
        StorageServer { Reply(200) }
            .use { storage ->
                val engine = storage.engine()
                val file = folder.newFile("long clip.mp4").apply { writeBytes(ByteArray(300_000)) }
                val targets =
                    listOf(
                        UploadTarget.Put("${storage.origin}/put", emptyMap()),
                        UploadTarget.DriveResumable("${storage.origin}/drive", emptyMap()),
                        UploadTarget.S3Post("${storage.origin}/post", mapOf("key" to "k")),
                    )
                for (target in targets) {
                    val prepared = engine.prepare(file, target)
                    val reports = mutableListOf<Pair<Long, Long>>()
                    engine.send(prepared) { sent, total -> reports += sent to total }
                    val total = prepared.bodyFile.length()
                    assertTrue(target.url, reports.size > 1)
                    assertEquals(target.url, total to total, reports.last())
                    assertTrue(target.url, reports.all { it.second == total })
                    assertEquals(
                        target.url,
                        reports.map { it.first }.sorted(),
                        reports.map { it.first },
                    )
                }
            }
    }

    @Test
    fun cancellingTheCallerCancelsTheTransfer() = runTest {
        val arrived = CompletableDeferred<Unit>()
        val release = CountDownLatch(1)
        StorageServer {
            arrived.complete(Unit)
            release.await()
            Reply(200)
        }
            .use { storage ->
                val engine = storage.engine()
                val prepared =
                    engine.prepare(staged(), UploadTarget.Put("${storage.origin}/x", emptyMap()))
                val call = async { runCatching { engine.send(prepared) } }
                arrived.await()
                call.cancelAndJoin()
                release.countDown()
                assertTrue(call.isCancelled)
            }
    }
}

internal suspend fun transferFailure(block: suspend () -> Unit): UploadError {
    try {
        block()
    } catch (exception: UploadException) {
        return exception.error
    }
    throw AssertionError("Expected an UploadException")
}

internal class StoredRequest(
    val method: String,
    val path: String,
    val query: String?,
    val headers: Map<String, List<String>>,
    val body: String,
) {
    val line: String
        get() = "$method $path" + query?.let { "?$it" }.orEmpty()
}

internal class StorageServer(private val responder: (StoredRequest) -> Reply?) : AutoCloseable {
    private val executor = Executors.newCachedThreadPool()
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    private val received = CopyOnWriteArrayList<StoredRequest>()

    val requests: List<StoredRequest>
        get() = received.toList()

    val authority: String
        get() = "127.0.0.1:${server.address.port}"

    val origin: String
        get() = "http://$authority"

    init {
        server.executor = executor
        server.createContext("/") { exchange ->
            val request =
                StoredRequest(
                    exchange.requestMethod,
                    exchange.requestURI.rawPath,
                    exchange.requestURI.rawQuery,
                    exchange.requestHeaders.entries.associate { it.key.lowercase() to it.value },
                    exchange.requestBody.readBytes().decodeToString(),
                )
            received += request
            val reply = responder(request)
            if (reply == null) {
                exchange.close()
                return@createContext
            }
            reply.headers.forEach { (name, value) -> exchange.responseHeaders.add(name, value) }
            exchange.sendResponseHeaders(reply.status, -1)
            exchange.close()
        }
        server.start()
    }

    fun engine() =
        UploadEngine(CapEnvironment.parse("http://localhost:3000", allowInsecureLocalhost = true)!!)

    override fun close() {
        server.stop(0)
        executor.shutdownNow()
    }
}
