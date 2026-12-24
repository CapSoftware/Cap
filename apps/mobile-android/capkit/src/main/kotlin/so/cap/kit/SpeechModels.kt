package so.cap.kit

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.MessageDigest
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request

data class SpeechModel(val id: String, val url: String, val bytes: Long, val sha256: String) {
    init {
        require(id.matches(Regex("[a-z0-9][a-z0-9._-]*"))) { "Invalid model id" }
        require(sha256.matches(Regex("[0-9a-f]{64}"))) { "Invalid SHA-256" }
        require(bytes > 0) { "Invalid model size" }
    }

    val fileName: String
        get() = "$id.bin"
}

object SpeechCatalogue {
    private const val REVISION = "5359861c739e955e79d9a303bcbc70fb988958b1"
    private const val BASE_URL = "https://huggingface.co/ggerganov/whisper.cpp/resolve/$REVISION"

    val TINY_EN =
        SpeechModel(
            id = "ggml-tiny.en-q5_1",
            url = "$BASE_URL/ggml-tiny.en-q5_1.bin",
            bytes = 32_166_155,
            sha256 = "c77c5766f1cef09b6b7d47f21b546cbddd4157886b3b5d6d4f709e91e66c7c2b",
        )

    val BASE_EN =
        SpeechModel(
            id = "ggml-base.en-q8_0",
            url = "$BASE_URL/ggml-base.en-q8_0.bin",
            bytes = 81_781_811,
            sha256 = "a4d4a0768075e13cfd7e19df3ae2dbc4a68d37d36a7dad45e8410c9a34f8c87e",
        )

    val ALL = listOf(TINY_EN, BASE_EN)
}

object SpeechModelChoice {
    const val SMALL_PHONE = 3L shl 30
    const val BASE_RUN = 300L shl 20

    fun forDownload(totalMemory: Long, lowRam: Boolean, fastCpu: Boolean): SpeechModel =
        if (lowRam || !fastCpu || totalMemory < SMALL_PHONE) SpeechCatalogue.TINY_EN
        else SpeechCatalogue.BASE_EN

    fun forRun(installed: List<SpeechModel>, headroom: Long): SpeechModel? {
        val base = SpeechCatalogue.BASE_EN.takeIf { it in installed }
        val tiny = SpeechCatalogue.TINY_EN.takeIf { it in installed }
        return if (base != null && (headroom >= BASE_RUN || tiny == null)) base else tiny
    }
}

sealed interface ModelState {
    data class Downloading(val received: Long, val total: Long) : ModelState

    data object Verifying : ModelState

    data class Ready(val file: File) : ModelState
}

enum class ModelFailure {
    NETWORK,
    SERVER,
    SIZE,
    HASH,
    STORAGE,
}

class ModelDownloadException(val failure: ModelFailure, message: String) : IOException(message)

class ModelStore(private val directory: File, private val client: OkHttpClient) {
    private val lock = Mutex()
    private var trusted: Stamp? = null

    private data class Stamp(val hash: String, val bytes: Long, val modified: Long)

    private fun stamp(model: SpeechModel, file: File) =
        Stamp(model.sha256, file.length(), file.lastModified())

    fun file(model: SpeechModel): File = File(directory, model.fileName)

    private fun part(model: SpeechModel): File = File(directory, model.fileName + ".part")

    fun installed(model: SpeechModel): File? =
        file(model).takeIf { it.isFile && it.length() == model.bytes }

    suspend fun verified(model: SpeechModel): File? = lock.withLock {
        withContext(Dispatchers.IO) {
            val file = installed(model) ?: return@withContext null
            if (trusted == stamp(model, file)) return@withContext file
            if (sha256(file) == model.sha256) {
                trusted = stamp(model, file)
                file
            } else {
                file.delete()
                null
            }
        }
    }

    suspend fun delete(model: SpeechModel) {
        lock.withLock {
            withContext(Dispatchers.IO) {
                file(model).delete()
                part(model).delete()
            }
        }
    }

    suspend fun download(model: SpeechModel, onState: (ModelState) -> Unit = {}): File =
        lock.withLock {
            withContext(Dispatchers.IO) {
                installed(model)?.let {
                    onState(ModelState.Ready(it))
                    return@withContext it
                }
                file(model).delete()
                directory.mkdirs()
                val part = part(model)
                if (part.length() > model.bytes) part.delete()
                fetch(model, part, onState)
                if (part.length() != model.bytes) {
                    throw ModelDownloadException(ModelFailure.NETWORK, "The download ended early")
                }
                onState(ModelState.Verifying)
                if (sha256(part) != model.sha256) {
                    part.delete()
                    throw ModelDownloadException(ModelFailure.HASH, "The model failed verification")
                }
                val target = file(model)
                Files.move(
                    part.toPath(),
                    target.toPath(),
                    StandardCopyOption.ATOMIC_MOVE,
                    StandardCopyOption.REPLACE_EXISTING,
                )
                trusted = stamp(model, target)
                onState(ModelState.Ready(target))
                target
            }
        }

    private suspend fun fetch(model: SpeechModel, part: File, onState: (ModelState) -> Unit) {
        var offset = if (part.isFile) part.length() else 0L
        if (offset == model.bytes) return
        if (directory.usableSpace < model.bytes - offset + SPACE_MARGIN) {
            throw ModelDownloadException(ModelFailure.STORAGE, "Not enough free space")
        }
        val request =
            Request.Builder()
                .url(model.url)
                .header("Accept-Encoding", "identity")
                .apply { if (offset > 0) header("Range", "bytes=$offset-") }
                .build()
        val call = client.newCall(request)
        coroutineScope {
            val canceller = launch {
                try {
                    awaitCancellation()
                } finally {
                    call.cancel()
                }
            }
            try {
                val response =
                    try {
                        call.execute()
                    } catch (exception: IOException) {
                        ensureActive()
                        throw ModelDownloadException(ModelFailure.NETWORK, "The download failed")
                    }
                response.use {
                    when {
                        response.code == 206 && offset > 0 -> {
                            val range = response.header("Content-Range").orEmpty()
                            if (!range.startsWith("bytes $offset-")) {
                                part.delete()
                                throw ModelDownloadException(
                                    ModelFailure.SERVER,
                                    "The server resumed from the wrong place",
                                )
                            }
                        }
                        response.code == 200 -> offset = 0
                        else -> {
                            if (response.code == 416) part.delete()
                            throw ModelDownloadException(
                                ModelFailure.SERVER,
                                "The server answered ${response.code}",
                            )
                        }
                    }
                    onState(ModelState.Downloading(offset, model.bytes))
                    val buffer = ByteArray(CHUNK)
                    var received = offset
                    var reported = offset
                    try {
                        saving { FileOutputStream(part, offset > 0) }
                            .use { output ->
                                response.body.byteStream().use { input ->
                                    while (true) {
                                        ensureActive()
                                        val read = input.read(buffer)
                                        if (read < 0) break
                                        if (received + read > model.bytes) {
                                            output.close()
                                            part.delete()
                                            throw ModelDownloadException(
                                                ModelFailure.SIZE,
                                                "The model is larger than expected",
                                            )
                                        }
                                        saving { output.write(buffer, 0, read) }
                                        received += read
                                        if (received - reported >= REPORT_EVERY) {
                                            reported = received
                                            onState(ModelState.Downloading(received, model.bytes))
                                        }
                                    }
                                }
                            }
                    } catch (exception: ModelDownloadException) {
                        throw exception
                    } catch (exception: IOException) {
                        ensureActive()
                        throw ModelDownloadException(ModelFailure.NETWORK, "The download broke off")
                    }
                    onState(ModelState.Downloading(received, model.bytes))
                }
            } finally {
                canceller.cancel()
            }
        }
    }

    /** A phone that can't keep the file is not a connection that broke: trying again won't help. */
    private inline fun <T> saving(work: () -> T): T =
        try {
            work()
        } catch (exception: IOException) {
            throw ModelDownloadException(ModelFailure.STORAGE, "The model couldn't be saved")
        }

    companion object {
        private const val CHUNK = 64 * 1024
        private const val REPORT_EVERY = 256 * 1024L
        private const val SPACE_MARGIN = 16L * 1024 * 1024

        fun sha256(file: File): String {
            val digest = MessageDigest.getInstance("SHA-256")
            file.inputStream().use { input ->
                val buffer = ByteArray(CHUNK)
                while (true) {
                    val read = input.read(buffer)
                    if (read < 0) break
                    digest.update(buffer, 0, read)
                }
            }
            return digest.digest().joinToString("") { "%02x".format(it) }
        }
    }
}
