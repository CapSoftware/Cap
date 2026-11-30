package so.cap.kit

import java.io.IOException
import java.time.Duration
import java.time.Instant
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.serialization.json.JsonObject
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
) {
    private val client =
        OkHttpClient.Builder()
            .followRedirects(false)
            .followSslRedirects(false)
            .retryOnConnectionFailure(false)
            .connectTimeout(Duration.ofSeconds(30))
            .readTimeout(Duration.ofSeconds(30))
            .writeTimeout(Duration.ofSeconds(30))
            .callTimeout(Duration.ofSeconds(120))
            .dispatcher(Dispatcher().apply { maxRequestsPerHost = 6 })
            .build()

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
        return try {
            CapJson.json.decodeFromString(serializer<Response>(), body)
        } catch (error: IllegalArgumentException) {
            throw CapApiException(CapApiError.InvalidResponse, error)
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
