package so.cap.mobile

import java.io.Closeable
import java.io.IOException
import java.io.InputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import kotlin.concurrent.thread
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject

class FixtureRelay(private val fixture: String) : Closeable {
    class Hold {
        private val gate = CountDownLatch(1)

        @Volatile
        var arrived = false
            private set

        val isHolding: Boolean
            get() = arrived && gate.count > 0

        fun release() = gate.countDown()

        internal fun await() {
            arrived = true
            gate.await()
        }
    }

    private class Reply(val status: Int, val type: String, val body: ByteArray)

    private val socket = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    private val client = OkHttpClient()

    val requests = CopyOnWriteArrayList<String>()
    val bodies = ConcurrentHashMap<String, String>()

    @Volatile var pageSize: Int? = null

    @Volatile var refusal: Hold? = null

    @Volatile var folderHold: Hold? = null

    @Volatile var createsFolders = false

    @Volatile var listsFolders = true

    @Volatile var emptyFirstPage = false

    @Volatile var emptySpaceId: String? = null

    @Volatile var refusesLaterPages = false

    @Volatile
    var capTitles: List<String> = emptyList()
        private set

    val origin: String
        get() = "http://127.0.0.1:${socket.localPort}"

    init {
        thread(isDaemon = true) {
            while (true) {
                val connection =
                    try {
                        socket.accept()
                    } catch (_: SocketException) {
                        return@thread
                    }
                thread(isDaemon = true) {
                    try {
                        connection.use(::serve)
                    } catch (_: IOException) {
                        return@thread
                    }
                }
            }
        }
    }

    private fun InputStream.line(): String {
        val line = StringBuilder()
        while (true) {
            val byte = read()
            if (byte < 0 || byte == '\n'.code) return line.toString().trimEnd('\r')
            line.append(byte.toChar())
        }
    }

    private fun serve(connection: Socket) {
        val input = connection.getInputStream().buffered()
        val request = input.line().split(' ')
        if (request.size < 2) return
        val (method, target) = request
        val headers = generateSequence {
            input.line().takeIf { it.isNotEmpty() }
        }
            .associate { it.substringBefore(':').lowercase() to it.substringAfter(':').trim() }
        val body = ByteArray(headers["content-length"]?.toIntOrNull() ?: 0)
        var read = 0
        while (read < body.size) {
            val count = input.read(body, read, body.size - read)
            if (count < 0) break
            read += count
        }
        requests += "$method $target"
        if (body.isNotEmpty()) bodies["$method $target"] = String(body)
        val reply = reply(method, target, headers, body)
        val head =
            "HTTP/1.1 ${reply.status} \r\nContent-Type: ${reply.type}\r\n" +
                "Content-Length: ${reply.body.size}\r\nConnection: close\r\n\r\n"
        val output = connection.getOutputStream()
        output.write(head.toByteArray(Charsets.ISO_8859_1))
        output.write(reply.body)
        output.flush()
    }

    private fun reply(
        method: String,
        target: String,
        headers: Map<String, String>,
        body: ByteArray,
    ): Reply {
        val refused = refusal
        if (refused != null && method == "PATCH" && target.endsWith("/sharing")) {
            refused.await()
            return Reply(500, "application/json", "{}".toByteArray())
        }
        if (method == "POST" && target == "/api/mobile/folders") folderHold?.await()
        if (createsFolders && method == "POST" && target == "/api/mobile/folders") {
            val asked = JSONObject(String(body))
            val folder =
                JSONObject()
                    .put("id", "folder_created")
                    .put("name", asked.getString("name"))
                    .put("color", asked.getString("color"))
                    .put("parentId", JSONObject.NULL)
                    .put("videoCount", 0)
            return Reply(200, "application/json", folder.toString().toByteArray())
        }
        if (refusesLaterPages && isRootList(method, target) && pageOf(target) > 1) {
            return Reply(500, "application/json", "{}".toByteArray())
        }
        val forwarded =
            Request.Builder()
                .url(fixture + target)
                .method(method, if (method == "GET") null else body.toRequestBody())
        for (name in listOf("authorization", "content-type", "user-agent", "x-cap-video-access")) {
            headers[name]?.let { forwarded.header(name, it) }
        }
        return client.newCall(forwarded.build()).execute().use { response ->
            val type = response.header("Content-Type") ?: "application/octet-stream"
            val bytes = response.body.bytes()
            if (!type.startsWith("application/json")) return Reply(response.code, type, bytes)
            val text = String(bytes).replace(fixture, origin)
            Reply(
                response.code,
                type,
                (if (isRootList(method, target)) paged(text, target) else text).toByteArray(),
            )
        }
    }

    private fun isRootList(method: String, target: String) =
        method == "GET" &&
            target.substringBefore('?') == "/api/mobile/caps" &&
            "folderId=" !in target

    private fun pageOf(target: String) =
        target
            .substringAfter('?', "")
            .split('&')
            .firstOrNull { it.startsWith("page=") }
            ?.substringAfter('=')
            ?.toIntOrNull() ?: 1

    private fun paged(list: String, target: String): String {
        val json = JSONObject(list)
        if (!listsFolders) json.put("folders", JSONArray())
        val caps = json.getJSONArray("caps")
        val all = (0 until caps.length()).map(caps::getJSONObject)
        capTitles = all.map { it.getString("title") }
        val page = pageOf(target)
        val emptySpace = emptySpaceId
        if (emptySpace != null && "spaceId=$emptySpace" in target) {
            json.put("folders", JSONArray())
            json.put("caps", JSONArray())
            json.put("page", page)
            json.put("total", 0)
            json.put("collectionTotal", 0)
            json.put("hasMore", false)
            return json.toString()
        }
        if (emptyFirstPage && page == 1) {
            json.put("caps", JSONArray())
            json.put("hasMore", true)
            return json.toString()
        }
        val size = pageSize ?: return json.toString()
        val from = (page - 1) * size
        json.put("caps", JSONArray(all.drop(from).take(size)))
        json.put("page", page)
        json.put("hasMore", from + size < all.size)
        return json.toString()
    }

    override fun close() {
        refusal?.release()
        folderHold?.release()
        socket.close()
    }
}
