package so.cap.mobile.app

import com.sun.net.httpserver.HttpServer
import java.io.Closeable
import java.net.InetAddress
import java.net.InetSocketAddress
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import so.cap.kit.CapEnvironment

class HeldReply(private val reply: Reply) {
    val arrived = CompletableDeferred<Unit>()
    val release = CompletableDeferred<Unit>()

    fun answer(): Reply {
        arrived.complete(Unit)
        runBlocking { release.await() }
        return reply
    }
}

// Answers each request on its own thread, so a test can hold one reply back while a later
// request is answered. LoopbackServer serves one connection at a time.
class ApiServer(handler: (RecordedRequest) -> Reply) : Closeable {
    val requests = CopyOnWriteArrayList<RecordedRequest>()

    private val executor = Executors.newCachedThreadPool()
    private val server =
        HttpServer.create(InetSocketAddress(InetAddress.getByName("127.0.0.1"), 0), 50)

    val environment: CapEnvironment
        get() =
            checkNotNull(
                CapEnvironment.parse(
                    "http://127.0.0.1:${server.address.port}",
                    allowInsecureLocalhost = true,
                )
            )

    init {
        server.executor = executor
        server.createContext("/") { exchange ->
            exchange.use {
                val request =
                    RecordedRequest(
                        method = exchange.requestMethod,
                        path = exchange.requestURI.toString(),
                        headers =
                            exchange.requestHeaders.entries.associate {
                                it.key.lowercase() to it.value.first()
                            },
                        body = exchange.requestBody.readBytes().decodeToString(),
                    )
                requests += request
                val reply = handler(request)
                reply.headers.forEach { (name, value) -> exchange.responseHeaders.add(name, value) }
                exchange.sendResponseHeaders(
                    reply.status,
                    if (reply.body.isEmpty()) -1 else reply.body.size.toLong(),
                )
                exchange.responseBody.write(reply.body)
            }
        }
        server.start()
    }

    fun count(method: String, path: String): Int = requests.count {
        it.method == method && it.path.substringBefore('?') == path
    }

    override fun close() {
        server.stop(0)
        executor.shutdownNow()
    }

    companion object {
        fun json(body: String, status: Int = 200) =
            Reply(status, mapOf("Content-Type" to "application/json"), body.toByteArray())
    }
}
