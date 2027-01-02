package so.cap.kit

import java.io.File
import java.io.IOException
import java.time.Duration
import java.time.Instant
import java.util.UUID
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine
import okhttp3.Call
import okhttp3.Callback
import okhttp3.Dispatcher
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.Response
import okio.Buffer
import okio.BufferedSink
import okio.ForwardingSink
import okio.buffer
import okio.source

sealed interface UploadError {
    data object InsecureTarget : UploadError

    data object FileUnavailable : UploadError

    data class Rejected(val status: Int) : UploadError

    data object TargetUnavailable : UploadError

    data class Transport(val error: CapApiError) : UploadError

    val description: String
        get() =
            when (this) {
                InsecureTarget -> "Cap returned an upload destination this app can't trust."
                FileUnavailable -> "The video file is no longer available."
                is Rejected -> "Cap couldn't take the file. It is still on this phone."
                TargetUnavailable -> "The upload link expired and couldn't be renewed yet."
                is Transport -> error.description
            }

    val isRetryable: Boolean
        get() =
            when (this) {
                is Rejected -> status == 408 || status == 429 || status in 500..599
                is Transport -> error.isRetryable
                TargetUnavailable -> true
                InsecureTarget,
                FileUnavailable -> false
            }
}

class UploadException(val error: UploadError) : Exception(error.description)

private val targetRefreshAfter = Duration.ofMinutes(25)

suspend fun <T> withLiveTarget(
    target: UploadTarget,
    issuedAt: Instant,
    refresh: suspend () -> UploadTarget?,
    now: Instant = Instant.now(),
    send: suspend (UploadTarget) -> T,
): T {
    val expired = Duration.between(issuedAt, now) >= targetRefreshAfter
    val fresh = if (expired) refresh() else null
    try {
        return send(fresh ?: target)
    } catch (error: UploadException) {
        if (error.error != UploadError.Rejected(403) || fresh != null) throw error
        val renewed =
            (if (expired) null else refresh())
                ?: throw UploadException(UploadError.TargetUnavailable)
        return send(renewed)
    }
}

internal object MultipartBody {
    fun write(
        fields: Map<String, String>,
        file: File,
        fileName: String,
        contentType: String,
        boundary: String,
        destination: File,
    ) {
        destination.outputStream().buffered().use { output ->
            fun append(text: String) = output.write(text.toByteArray())
            for (key in fields.keys.sorted()) {
                append("--$boundary\r\n")
                append("Content-Disposition: form-data; name=\"${sanitize(key)}\"\r\n\r\n")
                append("${fields.getValue(key)}\r\n")
            }
            append("--$boundary\r\n")
            append(
                "Content-Disposition: form-data; name=\"file\"; " +
                    "filename=\"${sanitize(fileName)}\"\r\n"
            )
            append("Content-Type: ${sanitize(contentType)}\r\n\r\n")
            file.inputStream().use { it.copyTo(output) }
            append("\r\n--$boundary--\r\n")
        }
    }

    fun sanitize(value: String): String = value.filter { it != '"' && it >= ' ' }
}

class PreparedUploadRequest
internal constructor(internal val request: Request, val bodyFile: File, val temporaryBody: File?)

class UploadEngine(
    private val environment: CapEnvironment,
    http: Lazy<OkHttpClient> = lazy { OkHttpClient() },
) {
    private val client by lazy {
        http.value
            .newBuilder()
            .dispatcher(Dispatcher())
            .followRedirects(false)
            .followSslRedirects(false)
            .retryOnConnectionFailure(false)
            .connectTimeout(Duration.ofSeconds(30))
            .readTimeout(Duration.ofSeconds(60))
            .writeTimeout(Duration.ofSeconds(60))
            .callTimeout(Duration.ofHours(24))
            .build()
    }

    internal fun validatedUrl(string: String): HttpUrl {
        val url = string.toHttpUrlOrNull()
        val written = UrlParts.parse(string)
        if (url == null || written == null || !written.names(url)) {
            throw UploadException(UploadError.InsecureTarget)
        }
        if (url.isHttps) return url
        val base = environment.baseUrl.toHttpUrlOrNull()
        if (base != null && !base.isHttps && CapEnvironment.isLocalDevelopmentHost(url.host)) {
            return url
        }
        throw UploadException(UploadError.InsecureTarget)
    }

    fun prepareRequest(
        file: File,
        fileName: String,
        contentType: String,
        size: Long,
        target: UploadTarget,
        workDirectory: File,
    ): PreparedUploadRequest {
        if (!file.isFile || !file.canRead()) throw UploadException(UploadError.FileUnavailable)
        val builder = Request.Builder().url(validatedUrl(target.url))
        return when (target) {
            is UploadTarget.S3Post -> {
                val boundary = "CapBoundary-${UUID.randomUUID()}"
                val destination = File(workDirectory, "${UUID.randomUUID()}.multipart")
                try {
                    MultipartBody.write(
                        target.fields,
                        file,
                        fileName,
                        contentType,
                        boundary,
                        destination,
                    )
                } catch (_: IOException) {
                    destination.delete()
                    throw UploadException(UploadError.FileUnavailable)
                }
                builder.header("Content-Type", "multipart/form-data; boundary=$boundary")
                builder.post(FileBody(destination))
                PreparedUploadRequest(builder.build(), destination, destination)
            }
            is UploadTarget.Put -> {
                apply(target.headers, builder)
                builder.put(FileBody(file))
                PreparedUploadRequest(builder.build(), file, null)
            }
            is UploadTarget.DriveResumable -> {
                apply(target.headers, builder)
                if (size > 0) builder.header("Content-Range", "bytes 0-${size - 1}/$size")
                builder.put(FileBody(file))
                PreparedUploadRequest(builder.build(), file, null)
            }
        }
    }

    suspend fun send(
        prepared: PreparedUploadRequest,
        onProgress: (sent: Long, total: Long) -> Unit = { _, _ -> },
    ) {
        val request = prepared.request
        val counted = request.body?.let { ProgressBody(it, onProgress) }
        val status =
            client
                .newCall(request.newBuilder().method(request.method, counted).build())
                .status()
                .getOrElse {
                    throw UploadException(UploadError.Transport(CapApiError.from(it)))
                }
        if (status !in 200..299) throw UploadException(UploadError.Rejected(status))
    }

    private fun apply(headers: Map<String, String>, builder: Request.Builder) {
        for ((name, value) in headers) {
            if (name.lowercase() in reservedHeaders) continue
            try {
                builder.header(name, value)
            } catch (_: IllegalArgumentException) {
                throw UploadException(UploadError.InsecureTarget)
            }
        }
    }

    private companion object {
        val reservedHeaders =
            setOf(
                "host",
                "content-length",
                "connection",
                "transfer-encoding",
                "authorization",
                "cookie",
            )

        fun UrlParts.names(url: HttpUrl): Boolean {
            val host = if (':' in url.host) "[${url.host}]" else url.host
            return userInfo == null &&
                scheme?.lowercase() == url.scheme &&
                this.host?.lowercase() == host &&
                (port ?: HttpUrl.defaultPort(url.scheme)) == url.port
        }

        suspend fun Call.status(): Result<Int> = suspendCancellableCoroutine { continuation ->
            continuation.invokeOnCancellation { cancel() }
            enqueue(
                object : Callback {
                    override fun onFailure(call: Call, e: IOException) {
                        continuation.resume(Result.failure(e))
                    }

                    override fun onResponse(call: Call, response: Response) {
                        response.close()
                        continuation.resume(Result.success(response.code))
                    }
                }
            )
        }
    }
}

private class FileBody(private val file: File) : RequestBody() {
    override fun contentType(): MediaType? = null

    override fun contentLength(): Long = file.length()

    override fun isOneShot(): Boolean = true

    override fun writeTo(sink: BufferedSink) {
        file.source().use { sink.writeAll(it) }
    }
}

private class ProgressBody(
    private val body: RequestBody,
    private val onProgress: (sent: Long, total: Long) -> Unit,
) : RequestBody() {
    override fun contentType(): MediaType? = body.contentType()

    override fun contentLength(): Long = body.contentLength()

    override fun isOneShot(): Boolean = body.isOneShot()

    override fun writeTo(sink: BufferedSink) {
        val total = contentLength()
        var sent = 0L
        val counting =
            object : ForwardingSink(sink) {
                    override fun write(source: Buffer, byteCount: Long) {
                        super.write(source, byteCount)
                        sent += byteCount
                        onProgress(sent, total)
                    }
                }
                .buffer()
        body.writeTo(counting)
        counting.flush()
    }
}
