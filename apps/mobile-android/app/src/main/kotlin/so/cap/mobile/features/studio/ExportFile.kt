package so.cap.mobile.features.studio

import android.media.MediaCodec
import android.media.MediaFormat
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.util.MediaFormatUtil
import androidx.media3.common.util.UnstableApi
import androidx.media3.muxer.BufferInfo
import androidx.media3.muxer.Mp4Muxer
import androidx.media3.muxer.SeekableMuxerOutput
import java.io.Closeable
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.CancellationException
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * The file an export writes. It appears under its own name only when it is complete, and a cancel
 * takes it away at once even while other threads are still writing.
 */
@OptIn(UnstableApi::class)
internal class ExportFile(private val out: File) {
    private val part = File(out.path + ".part")
    private val made = File(out.path + ".key")
    private var cancelled = false

    /** Whether the file is already there, made from exactly what [key] stands for. */
    fun holds(key: String): Boolean = out.isFile && made.isFile && made.readText() == key

    @Synchronized
    fun open(): Mp4Output {
        if (cancelled) throw CancellationException()
        made.delete()
        out.delete()
        return Mp4Output(FileOutputStream(part))
    }

    @Synchronized
    fun finish(key: String) {
        if (cancelled) throw CancellationException()
        check(part.renameTo(out)) { "Could not finish ${out.name}" }
        made.writeText(key)
    }

    @Synchronized
    fun discard() {
        part.delete()
    }

    @Synchronized
    fun cancel() {
        cancelled = true
        part.delete()
        made.delete()
        out.delete()
    }
}

/** An MP4 being written: one track of pictures and one of sound, each from its own thread. */
@OptIn(UnstableApi::class)
internal class Mp4Output(stream: FileOutputStream) : Closeable {
    private val lock = ReentrantLock()
    private val changed = lock.newCondition()
    private val muxer =
        Mp4Muxer.Builder(SeekableMuxerOutput.of(stream))
            .setSampleCopyingEnabled(true)
            .setSampleBatchingEnabled(true)
            .build()
    private var pictures = -1
    private var sound = -1
    private var picturesUs = 0L
    private var closed = false

    fun startPictures(format: MediaFormat) = lock.withLock {
        if (pictures < 0)
            pictures = muxer.addTrack(1, MediaFormatUtil.createFormatFromMediaFormat(format))
    }

    fun startSound(format: MediaFormat) = lock.withLock {
        sound = muxer.addTrack(2, MediaFormatUtil.createFormatFromMediaFormat(format))
    }

    fun picture(data: ByteBuffer, timeUs: Long, sync: Boolean) = lock.withLock {
        if (!closed) {
            write(pictures, data, timeUs, sync)
            picturesUs = maxOf(picturesUs, timeUs)
            changed.signalAll()
        }
    }

    /** Waits for the pictures to catch up, so the file can be played while it downloads. */
    fun sound(data: ByteBuffer, timeUs: Long) = lock.withLock {
        while (!closed && timeUs > picturesUs + LEAD_US) changed.await()
        if (closed) throw CancellationException()
        write(sound, data, timeUs, true)
    }

    fun endPictures(timeUs: Long) = lock.withLock {
        end(pictures, timeUs)
        picturesUs = Long.MAX_VALUE - LEAD_US
        changed.signalAll()
    }

    fun endSound(timeUs: Long) = lock.withLock { end(sound, timeUs) }

    private fun write(track: Int, data: ByteBuffer, timeUs: Long, sync: Boolean) {
        val flags = if (sync) C.BUFFER_FLAG_KEY_FRAME else 0
        muxer.writeSampleData(track, data, BufferInfo(timeUs, data.remaining(), flags))
    }

    private fun end(track: Int, timeUs: Long) {
        if (closed) return
        val info = BufferInfo(timeUs, 0, C.BUFFER_FLAG_END_OF_STREAM)
        muxer.writeSampleData(track, ByteBuffer.allocateDirect(0), info)
    }

    override fun close() = lock.withLock {
        if (!closed) {
            closed = true
            changed.signalAll()
            muxer.close()
        }
    }

    /** Closes a file nobody will read, so anything still writing to it stops. */
    fun abandon() {
        try {
            close()
        } catch (_: IOException) {} catch (_: RuntimeException) {}
    }

    private companion object {
        const val LEAD_US = 1_000_000L
    }
}

internal val MediaCodec.BufferInfo.isSync: Boolean
    get() = flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
