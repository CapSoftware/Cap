package so.cap.kit

import java.io.File
import java.io.IOException
import java.util.UUID
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType
import okhttp3.Request
import okhttp3.RequestBody
import okio.BufferedSink
import okio.source

sealed interface UploadError {
    data object InsecureTarget : UploadError

    data object FileUnavailable : UploadError

    val description: String
        get() =
            when (this) {
                InsecureTarget -> "Cap returned an upload destination this app can't trust."
                FileUnavailable -> "The video file is no longer available."
            }
}

class UploadException(val error: UploadError) : Exception(error.description)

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

class UploadEngine(private val environment: CapEnvironment) {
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
