package so.cap.mobile

import java.io.Closeable
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import kotlinx.coroutines.CompletableDeferred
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

    private class Reply(
        val status: Int,
        val type: String,
        val length: Long,
        val write: (OutputStream) -> Unit,
        val close: () -> Unit = {},
    ) {
        constructor(
            status: Int,
            type: String,
            body: ByteArray,
        ) : this(status, type, body.size.toLong(), { it.write(body) })
    }

    private val socket = ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))
    private val client = OkHttpClient()

    val requests = CopyOnWriteArrayList<String>()
    val bodies = ConcurrentHashMap<String, String>()
    val stored = ConcurrentHashMap<String, ByteArray>()
    val completed = CompletableDeferred<String>()

    @Volatile var pageSize: Int? = null

    /** Hangs up on every request, as a network that leads nowhere does. */
    @Volatile var unreachable = false

    @Volatile var refusal: Hold? = null

    @Volatile var uploadHold: Hold? = null

    @Volatile var folderHold: Hold? = null

    @Volatile var createsFolders = false

    @Volatile var commentHold: Hold? = null

    @Volatile var passwordHold: Hold? = null

    @Volatile var refusesComments = false

    /** Requests answered with a server error, as "PATCH /api/mobile/caps/cap_a/title". */
    @Volatile var refuses: Set<String> = emptySet()

    @Volatile var extraReplies: Map<String, Int> = emptyMap()

    @Volatile var editDuration: Double? = null

    @Volatile var editHold: Hold? = null

    /** Sends this file instead of every video the fixture has. */
    @Volatile var clip: ByteArray? = null

    @Volatile var refusesMedia = false

    @Volatile var createsRecordings = false

    @Volatile var refusesCompletion = false

    @Volatile var createdCap = "cap_rec"

    @Volatile var deletedCap: String? = null

    @Volatile var refusesRecordings = false

    @Volatile var recordingHold: Hold? = null

    /** Keeps the pieces of a recording waiting, as a network that has just gone does. */
    @Volatile var pieceHold: Hold? = null

    @Volatile var listsFolders = true

    @Volatile var emptyFirstPage = false

    @Volatile var emptySpaceId: String? = null

    @Volatile var refusesLaterPages = false

    @Volatile var storageStatus: Int? = null

    /** Keeps a file on its way to storage. */
    @Volatile var storageHold: Hold? = null

    @Volatile var organizationSettingsBody: String? = null

    @Volatile var sharingAudienceBody: String? = null

    @Volatile var sharingAudienceStatus: Int? = null

    @Volatile var savesNames = false

    @Volatile var savesOrganizations = false

    @Volatile var planBody: String? = null

    @Volatile var planStatus: Int? = null

    /** Plan reads whose answer is already decided, so changing it reaches only the next one. */
    val planAnswers = AtomicInteger()

    private val uploads = AtomicInteger()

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
        if (body.isNotEmpty()) bodies["$method $target"] = String(body)
        requests += "$method $target"
        if (unreachable) return
        val reply = reply(method, target, headers, body)
        val length = if (reply.length >= 0) "Content-Length: ${reply.length}\r\n" else ""
        val head =
            "HTTP/1.1 ${reply.status} \r\nContent-Type: ${reply.type}\r\n" +
                "${length}Connection: close\r\n\r\n"
        try {
            val output = connection.getOutputStream()
            output.write(head.toByteArray(Charsets.ISO_8859_1))
            reply.write(output)
            output.flush()
        } finally {
            reply.close()
        }
    }

    private fun reply(
        method: String,
        target: String,
        headers: Map<String, String>,
        body: ByteArray,
    ): Reply {
        if (method == "PUT" && target.startsWith("/upload/")) storageHold?.await()
        val storage = storageStatus
        if (storage != null && method == "PUT" && target.startsWith("/upload/")) {
            return Reply(storage, "text/plain", ByteArray(0))
        }
        if ("$method $target" in refuses) {
            return Reply(500, "application/json", "{}".toByteArray())
        }
        val refused = refusal
        if (refused != null && method == "PATCH" && target.endsWith("/sharing")) {
            refused.await()
            return Reply(500, "application/json", "{}".toByteArray())
        }
        if (savesNames && method == "PATCH" && target == "/api/mobile/user/profile") {
            val names = JSONObject(String(body))
            val user =
                JSONObject()
                    .put("id", "user_richie")
                    .put("name", names.getString("name"))
                    .put("lastName", names.opt("lastName"))
                    .put("email", "richie@cap.so")
                    .put("activeOrganizationId", "org_cap")
            return Reply(200, "application/json", user.toString().toByteArray())
        }
        if (refusesMedia && target.startsWith("/media/")) {
            return Reply(500, "text/plain", ByteArray(0))
        }
        val film = clip
        if (film != null && target.startsWith("/media/") && target.endsWith(".mp4")) {
            return Reply(200, "video/mp4", film)
        }
        if (method == "POST" && target == "/api/mobile/recordings") {
            recordingHold?.await()
            if (refusesRecordings) return Reply(404, "application/json", "{}".toByteArray())
            if (createsRecordings) {
                val created = """{"id":"$createdCap","shareUrl":"https://cap.so/s/$createdCap"}"""
                return Reply(200, "application/json", created.toByteArray())
            }
        }
        if (createsRecordings && target.startsWith("/api/mobile/recordings/")) {
            if (deletedCap?.let { "/$it/" in target } == true) {
                return Reply(404, "application/json", "{}".toByteArray())
            }
            if (target.endsWith("/segments/targets")) {
                val subpaths = JSONObject(String(body)).getJSONArray("subpaths")
                val uploads = JSONObject()
                for (index in 0 until subpaths.length()) {
                    val subpath = subpaths.getString(index)
                    uploads.put(
                        subpath,
                        JSONObject()
                            .put("type", "put")
                            .put("url", "$origin/storage/$subpath")
                            .put("headers", JSONObject()),
                    )
                }
                val targets = JSONObject().put("uploads", uploads).toString()
                return Reply(200, "application/json", targets.toByteArray())
            }
            if (target.endsWith("/complete")) {
                completed.complete(String(body))
                if (refusesCompletion) return Reply(403, "application/json", "{}".toByteArray())
                return success()
            }
        }
        if (createsRecordings && method == "PUT" && target.startsWith("/storage/")) {
            pieceHold?.await()
            stored[target.removePrefix("/storage/")] = body
            return Reply(200, "text/plain", ByteArray(0))
        }
        val edits = editDuration
        if (edits != null && target.matches(Regex("/api/mobile/caps/[^/]+/edit(/restore)?"))) {
            if (method == "POST") editHold?.await()
            val answer =
                if (method == "GET") """{"status":"available","duration":$edits,"hasEdits":false}"""
                else """{"success":true}"""
            return Reply(200, "application/json", answer.toByteArray())
        }
        if (method == "POST" && target == "/api/mobile/uploads") uploadHold?.await()
        if (method == "POST" && target == "/api/mobile/folders") folderHold?.await()
        if (method == "POST" && target.endsWith("/comments")) {
            commentHold?.await()
            if (refusesComments) return Reply(500, "application/json", "{}".toByteArray())
        }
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
        if (method == "POST" && target == "/api/mobile/user/blocks") return success()
        if (method == "POST" && target.matches(Regex("/api/mobile/caps/[A-Za-z0-9_-]+/report"))) {
            return success()
        }
        if (method == "PATCH" && target.endsWith("/password")) {
            passwordHold?.await()
            val id = target.removePrefix("/api/mobile/caps/").removeSuffix("/password")
            val detail =
                Request.Builder()
                    .url("$fixture/api/mobile/caps/$id")
                    .header("authorization", headers["authorization"].orEmpty())
                    .build()
            val cap =
                client.newCall(detail).execute().use {
                    JSONObject(it.body.string()).getJSONObject("cap")
                }
            cap.put("protected", !JSONObject(String(body)).isNull("password"))
            return Reply(
                200,
                "application/json",
                cap.toString().replace(fixture, origin).toByteArray(),
            )
        }
        if (refusesLaterPages && isRootList(method, target) && pageOf(target) > 1) {
            return Reply(500, "application/json", "{}".toByteArray())
        }
        if (
            savesOrganizations && method == "PATCH" && target == "/api/mobile/organization/settings"
        ) {
            val asked = JSONObject(String(body))
            val saved =
                JSONObject()
                    .put("id", "org_cap")
                    .put("name", asked.getString("name"))
                    .put("role", "owner")
                    .put("canManage", true)
                    .put("allowedEmailDomain", asked.opt("allowedEmailDomain"))
                    .put("domainVerified", false)
                    .toString()
            organizationSettingsBody = saved
            return Reply(200, "application/json", saved.toByteArray())
        }
        organizationSettingsBody?.let { settings ->
            if (method == "GET" && target == "/api/mobile/organization/settings") {
                return Reply(200, "application/json", settings.toByteArray())
            }
        }
        if (
            method == "GET" &&
                target.matches(Regex("/api/mobile/caps/[A-Za-z0-9_-]+/sharing/audience"))
        ) {
            val status = sharingAudienceStatus ?: 200
            val response =
                if (status == 200) {
                    sharingAudienceBody
                        ?: """{"hasOrganizationRestriction":true,"canOpenToAnyone":true}"""
                } else {
                    "{}"
                }
            return Reply(status, "application/json", response.toByteArray())
        }
        if (method == "GET" && target == "/api/desktop/plan") {
            val status = planStatus
            val replacement = planBody
            planAnswers.incrementAndGet()
            if (status != null || replacement != null) {
                val response = if (status == null || status == 200) replacement.orEmpty() else "{}"
                return Reply(status ?: 200, "application/json", response.toByteArray())
            }
        }
        val forwarded =
            Request.Builder()
                .url(fixture + target)
                .method(method, if (method == "GET") null else body.toRequestBody())
        for (name in listOf("authorization", "content-type", "user-agent", "x-cap-video-access")) {
            headers[name]?.let { forwarded.header(name, it) }
        }
        val response = client.newCall(forwarded.build()).execute()
        val type = response.header("Content-Type") ?: "application/octet-stream"
        if (!type.startsWith("application/json")) {
            return Reply(
                response.code,
                type,
                response.body.contentLength(),
                { response.body.byteStream().copyTo(it) },
                response::close,
            )
        }
        return response.use {
            val text = response.body.string().replace(fixture, origin)
            val isDetail =
                method == "GET" &&
                    target.startsWith("/api/mobile/caps/") &&
                    target.substringBefore('?').count { it == '/' } == 4
            val body =
                when {
                    isRootList(method, target) -> paged(text, target)
                    method == "POST" && target == "/api/mobile/uploads" -> withOwnId(text)
                    isDetail && extraReplies.isNotEmpty() -> withReplies(text)
                    else -> text
                }
            Reply(response.code, type, body.toByteArray())
        }
    }

    // The fixture gives the same id again until the file of the first one has arrived.
    private fun withOwnId(created: String): String {
        val number = uploads.incrementAndGet()
        return created.replace(Regex("cap_up[0-9]+")) { "${it.value}_$number" }
    }

    private fun withReplies(detail: String): String {
        val json = JSONObject(detail)
        val comments = json.optJSONArray("comments") ?: return detail
        val all = (0 until comments.length()).map(comments::getJSONObject)
        for ((parentId, count) in extraReplies) {
            val parent = all.firstOrNull { it.getString("id") == parentId } ?: continue
            for (number in 1..count) {
                val created = "2030-01-01T00:00:%02d.000Z".format(number)
                comments.put(
                    JSONObject(parent.toString())
                        .put("id", "relay_reply_$number")
                        .put("content", "Relay reply $number")
                        .put("timestamp", JSONObject.NULL)
                        .put("parentCommentId", parentId)
                        .put("createdAt", created)
                        .put("updatedAt", created)
                )
            }
        }
        return json.toString()
    }

    private fun success() = Reply(200, "application/json", """{"success":true}""".toByteArray())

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
        if ("folderId=" !in target) capTitles = all.map { it.getString("title") }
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
        storageHold?.release()
        folderHold?.release()
        pieceHold?.release()
        commentHold?.release()
        passwordHold?.release()
        editHold?.release()
        socket.close()
    }
}
