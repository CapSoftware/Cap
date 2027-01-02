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

    fun open(): Mp4Output = Mp4Output(stream())

    @Synchronized
    private fun stream(): FileOutputStream {
        if (cancelled) throw CancellationException()
        made.delete()
        out.delete()
        return FileOutputStream(part)
    }

    /** Makes the file from [recording] as it is. False when it isn't laid out for that. */
    fun copy(recording: File, key: String, each: (Float) -> Unit): Boolean {
        val copied =
            stream().use { to ->
                recording.inputStream().use { from ->
                    copyIndexFirst(from.channel, to.channel, each)
                }
            }
        if (copied) finish(key) else discard()
        return copied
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
    private val waiting = ArrayDeque<Pair<ByteBuffer, Long>>()
    private var waitingBytes = 0
    private var soundEndUs: Long? = null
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
            writeWaiting()
        }
    }

    /**
     * Sound goes in beside the pictures of its time, so the file can be played while it downloads.
     * What is ahead of them is kept, up to a few minutes of it.
     */
    fun sound(data: ByteBuffer, timeUs: Long) = lock.withLock {
        while (!closed && waitingBytes > MOST_WAITING) changed.await()
        if (closed) throw CancellationException()
        if (waiting.isEmpty() && timeUs <= picturesUs + LEAD_US) {
            write(sound, data, timeUs, true)
        } else {
            val kept = ByteBuffer.allocateDirect(data.remaining()).put(data)
            kept.flip()
            waiting += kept to timeUs
            waitingBytes += kept.remaining()
        }
    }

    fun endPictures(timeUs: Long) = lock.withLock {
        end(pictures, timeUs)
        picturesUs = Long.MAX_VALUE - LEAD_US
        writeWaiting()
    }

    fun endSound(timeUs: Long) = lock.withLock {
        soundEndUs = timeUs
        writeWaiting()
    }

    private fun writeWaiting() {
        while (waiting.isNotEmpty() && waiting.first().second <= picturesUs + LEAD_US) {
            val (data, timeUs) = waiting.removeFirst()
            waitingBytes -= data.remaining()
            write(sound, data, timeUs, true)
        }
        if (waiting.isEmpty()) {
            soundEndUs?.let { end(sound, it) }
            soundEndUs = null
        }
        changed.signalAll()
    }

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
        const val MOST_WAITING = 4_000_000
    }
}

internal val MediaCodec.BufferInfo.isSync: Boolean
    get() = flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
