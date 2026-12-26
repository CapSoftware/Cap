package so.cap.kit

import java.io.IOException
import java.time.Duration
import java.time.Instant
import java.util.Base64
import kotlin.coroutines.resume
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.serializer
import okhttp3.Call
import okhttp3.Callback
import okhttp3.Dispatcher
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response

internal enum class HttpMethod {
    GET,
    POST,
    PUT,
    PATCH,
    DELETE,
}

internal class ApiRequest(
    val method: HttpMethod = HttpMethod.GET,
    val path: List<String>,
    val query: List<Pair<String, String?>> = emptyList(),
    val body: JsonObject? = null,
    val authenticated: Boolean = true,
    val videoAccess: CapId? = null,
)

data class CredentialSnapshot(val apiKey: String, val userId: String)

class CapApi(
    val environment: CapEnvironment,
    private val userAgent: String,
    private val credentials: () -> CredentialSnapshot?,
    private val onUnauthorized: (CredentialSnapshot) -> Unit = {},
    http: Lazy<OkHttpClient> = lazy { OkHttpClient() },
) {
    private val client by lazy {
        http.value
            .newBuilder()
            .followRedirects(false)
            .followSslRedirects(false)
            .retryOnConnectionFailure(false)
            .connectTimeout(Duration.ofSeconds(30))
            .readTimeout(Duration.ofSeconds(30))
            .writeTimeout(Duration.ofSeconds(30))
            .callTimeout(Duration.ofSeconds(120))
            .dispatcher(Dispatcher().apply { maxRequestsPerHost = 6 })
            // OkHttp resends any request, a POST included, when the reply is 503 with
            // Retry-After: 0, and retryOnConnectionFailure(false) does not switch that off.
            .addNetworkInterceptor { chain ->
                val response = chain.proceed(chain.request())
                if (response.code == 503) {
                    response.newBuilder().removeHeader("Retry-After").build()
                } else {
                    response
                }
            }
            .build()
    }

    /** Builds the client, which loads the trusted certificates. Call it off the main thread. */
    fun prepare() {
        client
    }

    private val videoAccessTokens = mutableMapOf<CapId, CapUnlock>()

    internal fun makeUrl(request: ApiRequest): String {
        val url = StringBuilder(environment.baseUrl)
        for (segment in request.path) {
            if (segment.isEmpty() || segment == "." || segment == "..") {
                throw CapApiException(CapApiError.BadRequest)
            }
            url.append('/').append(percentEncode(segment))
        }
        val query = request.query.filter { !it.second.isNullOrEmpty() }
        query.forEachIndexed { index, (name, value) ->
            url.append(if (index == 0) '?' else '&')
            url.append(percentEncode(name)).append('=').append(percentEncode(value.orEmpty()))
        }
        return url.toString()
    }

    private fun makeHttpRequest(request: ApiRequest): Pair<Request, CredentialSnapshot?> {
        val builder = Request.Builder().url(makeUrl(request))
        builder.header("Accept", "application/json")
        builder.header("User-Agent", userAgent)
        var snapshot: CredentialSnapshot? = null
        if (request.authenticated) {
            snapshot = credentials() ?: throw CapApiException(CapApiError.MissingSession)
            builder.header("Authorization", "Bearer ${snapshot.apiKey}")
            request.videoAccess?.let(::videoAccessToken)?.let {
                builder.header("X-Cap-Video-Access", it)
            }
        }
        val body =
            when {
                request.body != null -> request.body.toString().toByteArray().toRequestBody(json)
                request.method == HttpMethod.GET || request.method == HttpMethod.DELETE -> null
                else -> ByteArray(0).toRequestBody()
            }
        return builder.method(request.method.name, body).build() to snapshot
    }

    internal suspend fun send(request: ApiRequest): String {
        val (httpRequest, snapshot) =
            try {
                makeHttpRequest(request)
            } catch (error: IllegalArgumentException) {
                throw CapApiException(CapApiError.BadRequest, error)
            }

        var attempt = 0
        while (true) {
            val outcome = client.newCall(httpRequest).await()
            val failure = outcome.exceptionOrNull()
            if (failure != null) {
                if (
                    request.method == HttpMethod.GET && attempt == 0 && failure.isLostConnection()
                ) {
                    attempt += 1
                    continue
                }
                throw CapApiException(CapApiError.from(failure), failure)
            }
            val (status, body) = outcome.getOrThrow()
            val error = CapApiError.from(status) ?: return body
            if (error == CapApiError.Unauthorized && snapshot != null) onUnauthorized(snapshot)
            throw CapApiException(error)
        }
    }

    internal suspend inline fun <reified Response> fetch(request: ApiRequest): Response {
        val body = send(request)
        return withContext(Dispatchers.Default) {
            try {
                CapJson.json.decodeFromString(serializer<Response>(), body)
            } catch (error: IllegalArgumentException) {
                throw CapApiException(CapApiError.InvalidResponse, error)
            }
        }
    }

    private fun mobile(
        method: HttpMethod,
        vararg path: String,
        query: List<Pair<String, String?>> = emptyList(),
        body: JsonObject? = null,
        authenticated: Boolean = true,
        access: CapId? = null,
    ) = ApiRequest(method, mobilePath + path, query, body, authenticated, access)

    private suspend fun expectSuccess(request: ApiRequest) {
        if (!fetch<SuccessResponse>(request).success) {
            throw CapApiException(CapApiError.InvalidResponse)
        }
    }

    suspend fun authConfig(): AuthConfig =
        fetch(mobile(HttpMethod.GET, "session", "config", authenticated = false))

    suspend fun requestEmailCode(email: String) {
        val body = buildJsonObject { put("email", EmailValidator.normalize(email)) }
        expectSuccess(
            mobile(
                HttpMethod.POST,
                "session",
                "email",
                "request",
                body = body,
                authenticated = false,
            )
        )
    }

    suspend fun verifyEmailCode(email: String, code: String): ApiKeySession {
        val body = buildJsonObject {
            put("email", EmailValidator.normalize(email))
            put("code", code)
        }
        val session: ApiKeySession =
            fetch(
                mobile(
                    HttpMethod.POST,
                    "session",
                    "email",
                    "verify",
                    body = body,
                    authenticated = false,
                )
            )
        if (!ApiKeyValidator.isPlausible(session.apiKey) || CapId.parse(session.userId) == null) {
            throw CapApiException(CapApiError.InvalidResponse)
        }
        return session
    }

    fun sessionRequestUrl(provider: String, state: String): String {
        val redirectUri = percentEncode(AuthCallback.REDIRECT_URI)
        return "${environment.baseUrl}${CapKit.API_PATH_PREFIX}/session/request" +
            "?redirectUri=$redirectUri&provider=${percentEncode(provider)}" +
            "&state=${percentEncode(state)}"
    }

    suspend fun revokeSession() = expectSuccess(mobile(HttpMethod.POST, "session", "revoke"))

    suspend fun bootstrap(): Bootstrap = fetch(mobile(HttpMethod.GET, "bootstrap"))

    suspend fun setActiveOrganization(organizationId: String): Bootstrap {
        val body = buildJsonObject { put("organizationId", organizationId) }
        return fetch(mobile(HttpMethod.PATCH, "user", "active-organization", body = body))
    }

    suspend fun updateProfile(name: String, lastName: String?): CapUser {
        val body = buildJsonObject {
            put("name", name)
            put("lastName", lastName)
        }
        return fetch(mobile(HttpMethod.PATCH, "user", "profile", body = body))
    }

    suspend fun updateProfileImage(image: EncodedImage): CapUser =
        fetch(mobile(HttpMethod.PUT, "user", "profile", "image", body = image.payload))

    suspend fun removeProfileImage(): CapUser =
        fetch(mobile(HttpMethod.DELETE, "user", "profile", "image"))

    suspend fun requestAccountDeletion() {
        val body = buildJsonObject { put("confirmation", "DELETE") }
        expectSuccess(mobile(HttpMethod.POST, "user", "account-deletion", body = body))
    }

    suspend fun blockUser(userId: String) {
        val body = buildJsonObject { put("userId", userId) }
        expectSuccess(mobile(HttpMethod.POST, "user", "blocks", body = body))
    }

    suspend fun notificationPreferences(): NotificationPreferences =
        fetch(mobile(HttpMethod.GET, "user", "notification-preferences"))

    suspend fun setNotification(
        kind: NotificationPreferences.Kind,
        enabled: Boolean,
    ): NotificationPreferences {
        val body = buildJsonObject { put(kind.rawValue, enabled) }
        return fetch(mobile(HttpMethod.PATCH, "user", "notification-preferences", body = body))
    }

    suspend fun registerPushToken(token: String, environment: PushEnvironment) {
        val body = buildJsonObject {
            put("token", token)
            put("environment", environment.rawValue)
        }
        expectSuccess(mobile(HttpMethod.POST, "user", "push-tokens", body = body))
    }

    suspend fun removePushToken(token: String) {
        val body = buildJsonObject { put("token", token) }
        expectSuccess(mobile(HttpMethod.POST, "user", "push-tokens", "remove", body = body))
    }

    suspend fun listCaps(
        folderId: String? = null,
        spaceId: String? = null,
        page: Int = 1,
        limit: Int = 30,
    ): CapsPage {
        val query =
            listOf(
                "folderId" to folderId,
                "spaceId" to spaceId,
                "page" to page.coerceAtLeast(1).toString(),
                "limit" to limit.coerceIn(1, 50).toString(),
            )
        return fetch(mobile(HttpMethod.GET, "caps", query = query))
    }

    suspend fun capStatuses(ids: List<String>): List<CapStatus> {
        val unique = ids.distinct().sorted().take(25)
        if (unique.isEmpty()) return emptyList()
        val body = buildJsonObject { putJsonArray("ids") { unique.forEach(::add) } }
        return fetch<CapStatusesResponse>(mobile(HttpMethod.POST, "caps", "statuses", body = body))
            .caps
    }

    suspend fun createFolder(name: String, color: FolderColor, spaceId: String?): Folder {
        val body = buildJsonObject {
            put("name", name)
            put("color", color.rawValue)
            if (spaceId != null) put("spaceId", spaceId)
        }
        return fetch(mobile(HttpMethod.POST, "folders", body = body))
    }

    suspend fun cap(id: CapId): CapDetail =
        fetch(mobile(HttpMethod.GET, "caps", id.rawValue, access = id))

    suspend fun capAccess(id: CapId): CapAccessStatus =
        fetch<CapAccessResponse>(mobile(HttpMethod.GET, "caps", id.rawValue, "access", access = id))
            .status

    suspend fun unlockCap(id: CapId, password: String) {
        val body = buildJsonObject { put("password", password) }
        val unlock: CapUnlock =
            fetch(mobile(HttpMethod.POST, "caps", id.rawValue, "unlock", body = body))
        if (unlock.accessToken.isEmpty() || unlock.accessToken.toByteArray().size > 4096) {
            throw CapApiException(CapApiError.InvalidResponse)
        }
        rememberVideoAccess(id, unlock)
    }

    suspend fun trackView(id: CapId, sessionId: String) {
        val body = buildJsonObject { put("sessionId", sessionId) }
        expectSuccess(
            mobile(HttpMethod.POST, "caps", id.rawValue, "views", body = body, access = id)
        )
    }

    suspend fun reportCap(id: CapId, reason: ContentReportReason) {
        val body = buildJsonObject { put("reason", reason.rawValue) }
        expectSuccess(
            mobile(HttpMethod.POST, "caps", id.rawValue, "report", body = body, access = id)
        )
    }

    suspend fun updateSharing(
        id: CapId,
        isPublic: Boolean,
        linkAccess: LinkAccess? = null,
    ): CapSummary {
        val body = buildJsonObject {
            put("public", isPublic)
            if (linkAccess != null) put("linkAccess", linkAccess.rawValue)
        }
        return fetch(mobile(HttpMethod.PATCH, "caps", id.rawValue, "sharing", body = body))
    }

    suspend fun sharingAudience(id: CapId): SharingAudience =
        fetch(mobile(HttpMethod.GET, "caps", id.rawValue, "sharing", "audience"))

    suspend fun updateTitle(id: CapId, title: String): CapSummary {
        val body = buildJsonObject { put("title", title) }
        return fetch(mobile(HttpMethod.PATCH, "caps", id.rawValue, "title", body = body))
    }

    suspend fun updatePassword(id: CapId, password: String?): CapSummary {
        val body = buildJsonObject { put("password", password) }
        return fetch(mobile(HttpMethod.PATCH, "caps", id.rawValue, "password", body = body))
    }

    suspend fun deleteCap(id: CapId) = expectSuccess(mobile(HttpMethod.DELETE, "caps", id.rawValue))

    suspend fun editState(id: CapId): CapEditState =
        fetch(mobile(HttpMethod.GET, "caps", id.rawValue, "edit"))

    suspend fun saveEdit(id: CapId, timeline: EditTimeline) {
        if (timeline.clips.isEmpty()) throw CapApiException(CapApiError.BadRequest)
        val body = encode(CapEditBody(timeline.sourceDuration, timeline.keepRanges))
        expectSuccess(mobile(HttpMethod.POST, "caps", id.rawValue, "edit", body = body))
    }

    suspend fun restoreOriginal(id: CapId) =
        expectSuccess(mobile(HttpMethod.POST, "caps", id.rawValue, "edit", "restore"))

    suspend fun playback(id: CapId): Playback =
        fetch(mobile(HttpMethod.GET, "caps", id.rawValue, "playback", access = id))

    suspend fun download(id: CapId): DownloadLink =
        fetch(mobile(HttpMethod.GET, "caps", id.rawValue, "download", access = id))

    suspend fun capAnalytics(id: CapId, range: AnalyticsRange): AnalyticsResponse {
        val query = listOf("range" to range.rawValue)
        return fetch(mobile(HttpMethod.GET, "caps", id.rawValue, "analytics", query = query))
    }

    suspend fun organizationAnalytics(
        range: AnalyticsRange,
        spaceId: String? = null,
    ): AnalyticsResponse {
        val query = listOf("range" to range.rawValue, "spaceId" to spaceId)
        return fetch(mobile(HttpMethod.GET, "analytics", query = query))
    }

    suspend fun organizationSettings(): OrganizationSettings =
        fetch(mobile(HttpMethod.GET, "organization", "settings"))

    suspend fun updateOrganizationSettings(
        name: String,
        allowedEmailDomain: String?,
    ): OrganizationSettings {
        val body = buildJsonObject {
            put("name", name)
            put("allowedEmailDomain", allowedEmailDomain)
        }
        return fetch(mobile(HttpMethod.PATCH, "organization", "settings", body = body))
    }

    suspend fun updateOrganizationIcon(image: EncodedImage): OrganizationSettings =
        fetch(mobile(HttpMethod.PUT, "organization", "settings", "icon", body = image.payload))

    suspend fun removeOrganizationIcon(): OrganizationSettings =
        fetch(mobile(HttpMethod.DELETE, "organization", "settings", "icon"))

    suspend fun importLoom(url: String): LoomImportResult {
        val body = buildJsonObject { put("loomUrl", url) }
        return fetch(mobile(HttpMethod.POST, "imports", "loom", body = body))
    }

    suspend fun createComment(
        id: CapId,
        content: String,
        timestamp: Double?,
        parentCommentId: String? = null,
    ): CapComment {
        val body = buildJsonObject {
            put("content", content)
            put("timestamp", finite(timestamp))
            if (parentCommentId != null) put("parentCommentId", parentCommentId)
        }
        return fetch(
            mobile(HttpMethod.POST, "caps", id.rawValue, "comments", body = body, access = id)
        )
    }

    suspend fun deleteComment(commentId: String) =
        expectSuccess(mobile(HttpMethod.DELETE, "comments", commentId))

    suspend fun createReaction(id: CapId, emoji: String, timestamp: Double?): CapComment {
        val body = buildJsonObject {
            put("content", emoji)
            put("timestamp", finite(timestamp))
        }
        return fetch(
            mobile(HttpMethod.POST, "caps", id.rawValue, "reactions", body = body, access = id)
        )
    }

    suspend fun createUpload(input: UploadRequest): UploadCreated =
        fetch(mobile(HttpMethod.POST, "uploads", body = encode(input)))

    suspend fun updateUploadProgress(id: CapId, uploaded: Long, total: Long) {
        val body = buildJsonObject {
            put("uploaded", uploaded)
            put("total", total)
        }
        expectSuccess(mobile(HttpMethod.POST, "uploads", id.rawValue, "progress", body = body))
    }

    suspend fun completeUpload(id: CapId, rawFileKey: String, contentLength: Long?) {
        val body = buildJsonObject {
            put("rawFileKey", rawFileKey)
            if (contentLength != null) put("contentLength", contentLength)
        }
        expectSuccess(mobile(HttpMethod.POST, "uploads", id.rawValue, "complete", body = body))
    }

    suspend fun freshUploadTarget(
        id: CapId,
        rawFileKey: String,
        contentType: String,
    ): UploadTarget? {
        val body = buildJsonObject {
            put("rawFileKey", rawFileKey)
            put("contentType", contentType)
        }
        val request = mobile(HttpMethod.POST, "uploads", id.rawValue, "target", body = body)
        return try {
            fetch<UploadTargetResponse>(request).upload
        } catch (error: CapApiException) {
            if (error.error != CapApiError.NotFound) throw error
            null
        }
    }

    suspend fun createRecording(
        fileName: String,
        width: Int,
        height: Int,
        fps: Int,
        organizationId: String?,
        folderId: String?,
    ): RecordingCreated {
        val body = buildJsonObject {
            if (organizationId != null) put("organizationId", organizationId)
            if (folderId != null) put("folderId", folderId)
            put("fileName", fileName)
            put("width", width)
            put("height", height)
            put("fps", fps)
        }
        return fetch(mobile(HttpMethod.POST, "recordings", body = body))
    }

    suspend fun recordingUploadTargets(
        id: CapId,
        subpaths: List<String>,
    ): Map<String, UploadTarget> {
        val body = buildJsonObject { putJsonArray("subpaths") { subpaths.forEach(::add) } }
        val request =
            mobile(HttpMethod.POST, "recordings", id.rawValue, "segments", "targets", body = body)
        return fetch<RecordingTargetsResponse>(request).uploads
    }

    suspend fun completeRecording(id: CapId, completion: RecordingCompletion) =
        expectSuccess(
            mobile(
                HttpMethod.POST,
                "recordings",
                id.rawValue,
                "complete",
                body = encode(completion),
            )
        )

    suspend fun plan(): PlanStatus = fetch(ApiRequest(path = listOf("api", "desktop", "plan")))

    fun authorizationHeader(url: String): String? = mediaHeaders(url)["Authorization"]

    fun mediaHeaders(url: String): Map<String, String> {
        val target = environment.sameOrigin(url) ?: return emptyMap()
        val authorization = credentials()?.let { "Bearer ${it.apiKey}" } ?: return emptyMap()
        val parts = target.pathSegments.filter { it.isNotEmpty() }
        val capId =
            when {
                parts.size == 5 &&
                    parts.take(3) == mobilePath + "caps" &&
                    parts[4] == "thumbnail" -> parts[3]
                parts == listOf("api", "playlist") -> target.queryParameter("videoId")
                else -> null
            }
        val token = capId?.let(CapId::parse)?.let(::videoAccessToken)
        return buildMap {
            put("Authorization", authorization)
            if (token != null) put("X-Cap-Video-Access", token)
        }
    }

    private fun videoAccessToken(id: CapId): String? =
        synchronized(videoAccessTokens) {
            val unlock = videoAccessTokens[id] ?: return null
            if (!unlock.expiresAt.isAfter(Instant.now())) {
                videoAccessTokens.remove(id)
                return null
            }
            unlock.accessToken
        }

    internal fun rememberVideoAccess(id: CapId, unlock: CapUnlock) {
        synchronized(videoAccessTokens) { videoAccessTokens[id] = unlock }
    }

    fun hasVideoAccess(id: CapId): Boolean = videoAccessToken(id) != null

    fun clearVideoAccess() {
        synchronized(videoAccessTokens) { videoAccessTokens.clear() }
    }

    private companion object {
        val json = "application/json".toMediaType()

        val mobilePath = CapKit.API_PATH_PREFIX.split('/').filter { it.isNotEmpty() }

        fun finite(value: Double?): Double? {
            if (value != null && !value.isFinite()) throw CapApiException(CapApiError.BadRequest)
            return value
        }

        inline fun <reified Body> encode(value: Body): JsonObject =
            try {
                CapJson.json.encodeToJsonElement(serializer<Body>(), value).jsonObject
            } catch (error: IllegalArgumentException) {
                throw CapApiException(CapApiError.BadRequest, error)
            }

        const val UNRESERVED = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~"

        fun percentEncode(value: String): String =
            value.toByteArray().joinToString("") { byte ->
                val character = byte.toInt().toChar()
                if (character in UNRESERVED) character.toString()
                else "%%%02X".format(byte.toInt() and 0xFF)
            }

        // The failure travels as a value: with assertions on, kotlinx.coroutines rethrows a copy
        // of an exception that crosses a resume, which hides the original's type and cause.
        suspend fun Call.await(): Result<Pair<Int, String>> =
            suspendCancellableCoroutine { continuation ->
                continuation.invokeOnCancellation { cancel() }
                enqueue(
                    object : Callback {
                        override fun onFailure(call: Call, e: IOException) {
                            continuation.resume(Result.failure(e))
                        }

                        override fun onResponse(call: Call, response: Response) {
                            continuation.resume(
                                try {
                                    Result.success(response.use { it.code to it.body.string() })
                                } catch (error: IOException) {
                                    Result.failure(error)
                                }
                            )
                        }
                    }
                )
            }
    }
}

@Serializable
internal class SuccessResponse(
    @Serializable(with = StrictBooleanSerializer::class) val success: Boolean
)

@Serializable internal class RecordingTargetsResponse(val uploads: Map<String, UploadTarget>)

@Serializable internal class UploadTargetResponse(val upload: UploadTarget)

@Serializable
internal class CapEditBody(val sourceDuration: Double, val keepRanges: List<EditRange>)

class EncodedImage(val data: ByteArray, val contentType: String, val fileName: String) {
    internal val payload: JsonObject
        get() = buildJsonObject {
            put("data", Base64.getEncoder().encodeToString(data))
            put("contentType", contentType)
            put("fileName", fileName)
        }
}

@Serializable
data class UploadRequest(
    val organizationId: String?,
    val folderId: String?,
    val fileName: String,
    val contentType: String,
    val contentLength: Long?,
    val durationSeconds: Double?,
    val width: Int?,
    val height: Int?,
    val fps: Double?,
)

@Serializable data class RecordingCreated(val id: String, val shareUrl: String)

@Serializable
data class RecordingCompletion(
    val durationSeconds: Double,
    val totalBytes: Long,
    val videoSegments: List<Segment>,
    val audioSegments: List<Segment>,
) {
    @Serializable data class Segment(val index: Int, val duration: Double)
}
