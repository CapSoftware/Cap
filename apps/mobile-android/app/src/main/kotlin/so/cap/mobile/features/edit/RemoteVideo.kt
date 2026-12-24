package so.cap.mobile.features.edit

import android.media.MediaDataSource
import android.media.MediaExtractor
import android.net.Uri
import androidx.annotation.OptIn
import androidx.core.net.toUri
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import java.io.Closeable
import java.io.File
import java.util.concurrent.Executors
import okhttp3.OkHttpClient
import so.cap.kit.RemoteBytes
import so.cap.mobile.features.studio.VideoSource

/**
 * One uploaded video, downloaded once and shared by the picture, the film, the sound and playback.
 * What the page before the editor has already played isn't downloaded again.
 */
@OptIn(UnstableApi::class)
internal class RemoteVideo(
    client: OkHttpClient,
    private val url: String,
    directory: File,
    findKept: () -> RemoteBytes.Kept?,
) : Closeable {
    private val connections = Executors.newFixedThreadPool(CONNECTIONS)
    private val bytes = RemoteBytes(client, url, directory, connections, findKept)

    val source: VideoSource = { extractor: MediaExtractor ->
        extractor.setDataSource(ExtractorSource(bytes))
    }

    val forPlayer = DataSource.Factory { PlayerSource(bytes, url.toUri()) }

    fun fill(limit: Long) = bytes.fill(limit)

    override fun close() {
        bytes.close()
        connections.shutdown()
    }

    private class ExtractorSource(private val bytes: RemoteBytes) : MediaDataSource() {
        override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int =
            bytes.read(position, buffer, offset, size)

        override fun getSize(): Long = bytes.size()

        override fun close() = Unit
    }

    private class PlayerSource(private val bytes: RemoteBytes, private val uri: Uri) :
        BaseDataSource(true) {
        private var position = 0L
        private var remaining = 0L
        private var opened = false

        override fun open(dataSpec: DataSpec): Long {
            transferInitializing(dataSpec)
            position = dataSpec.position
            val rest = bytes.size() - position
            remaining =
                if (dataSpec.length == C.LENGTH_UNSET.toLong()) rest
                else minOf(rest, dataSpec.length)
            opened = true
            transferStarted(dataSpec)
            return remaining
        }

        override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
            if (length == 0) return 0
            if (remaining <= 0) return C.RESULT_END_OF_INPUT
            val wanted = minOf(length.toLong(), remaining).toInt()
            val read = bytes.read(position, buffer, offset, wanted, RemoteBytes.STREAMING)
            if (read < 0) return C.RESULT_END_OF_INPUT
            position += read
            remaining -= read
            bytesTransferred(read)
            return read
        }

        override fun getUri(): Uri = uri

        override fun close() {
            if (!opened) return
            opened = false
            transferEnded()
        }
    }

    private companion object {
        const val CONNECTIONS = 4
    }
}
