package so.cap.media

import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import android.os.Build
import androidx.annotation.OptIn
import androidx.media3.common.util.MediaFormatUtil
import androidx.media3.common.util.UnstableApi
import androidx.media3.muxer.BufferInfo
import androidx.media3.muxer.Mp4Muxer
import androidx.media3.muxer.MuxerException
import androidx.media3.muxer.SeekableMuxerOutput
import java.io.File
import java.io.IOException
import java.io.RandomAccessFile
import java.nio.ByteBuffer

object TrackFiles {
    fun hasVideoPrefix(directory: File): Boolean =
        File(directory, Segment(SegmentTrack.VIDEO, 0, 0.0, 0).fileName).isFile &&
            completeFragment(File(directory, Segment(SegmentTrack.VIDEO, 1, 0.0, 0).fileName))

    private fun completeFragment(file: File): Boolean {
        if (!file.isFile) return false
        return RandomAccessFile(file, "r").use { input ->
            val size = input.length()
            if (size < 16) return@use false
            val moof = input.readInt().toLong()
            if (moof < 8 || input.readInt() != MOOF) throw IOException("Invalid movie fragment")
            if (moof > size - 8) return@use false
            input.seek(moof)
            val mdat = input.readInt()
            if (mdat <= 8 || input.readInt() != MDAT || moof + mdat < size) {
                throw IOException("Invalid fragment data")
            }
            moof + mdat == size
        }
    }

    fun join(
        directory: File,
        track: SegmentTrack,
        out: File,
        recovering: Boolean = false,
    ): Boolean {
        val initialization = File(directory, Segment(track, 0, 0.0, 0).fileName)
        if (!initialization.isFile) return false
        val files =
            directory
                .listFiles { file ->
                    file.name.startsWith(track.label + "_") && file.name.endsWith(".m4s")
                }
                ?.sortedBy { it.name } ?: throw IOException("Couldn't list recording segments")
        val segments = if (recovering) files.dropLastWhile { !completeFragment(it) } else files
        if (segments.isEmpty()) return false
        out.outputStream().buffered().use { output ->
            (listOf(initialization) + segments).forEach { file ->
                file.inputStream().use { it.copyTo(output) }
            }
        }
        return true
    }

    fun mux(inputs: List<File>, out: File, videoDuration: Double?) {
        val extractors = inputs.map { MediaExtractor() }
        try {
            val formats = extractors.mapIndexed { index, extractor ->
                extractor.setDataSource(inputs[index].path)
                if (extractor.trackCount == 0) throw IOException("No track in input")
                extractor.selectTrack(0)
                extractor.getTrackFormat(0)
            }
            val videoEndUs = videoDuration?.let { (it * MICROS).toLong() }
            if (
                Build.VERSION.SDK_INT == Build.VERSION_CODES.Q &&
                    videoEndUs != null &&
                    videoEndUs > 0
            ) {
                muxWithExplicitEnd(out, formats, extractors, videoEndUs)
                return
            }
            val muxer = MediaMuxer(out.path, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
            try {
                val tracks = formats.map(muxer::addTrack)
                muxer.start()
                copySamples(extractors, tracks, videoEndUs, muxer::writeSampleData)
                muxer.stop()
            } finally {
                muxer.release()
            }
        } finally {
            extractors.forEach { it.release() }
        }
    }

    @OptIn(UnstableApi::class)
    private fun muxWithExplicitEnd(
        out: File,
        formats: List<MediaFormat>,
        extractors: List<MediaExtractor>,
        videoEndUs: Long,
    ) {
        try {
            Mp4Muxer.Builder(SeekableMuxerOutput.of(out.path)).build().use { muxer ->
                val tracks = formats.map {
                    muxer.addTrack(MediaFormatUtil.createFormatFromMediaFormat(it))
                }
                copySamples(extractors, tracks, videoEndUs) { track, data, info ->
                    data.position(0).limit(info.size)
                    muxer.writeSampleData(
                        track,
                        data,
                        BufferInfo(info.presentationTimeUs, info.size, info.flags),
                    )
                }
            }
        } catch (error: MuxerException) {
            throw IOException(error)
        } catch (error: IllegalArgumentException) {
            throw IOException(error)
        }
    }

    private inline fun copySamples(
        extractors: List<MediaExtractor>,
        tracks: List<Int>,
        videoEndUs: Long?,
        write: (Int, ByteBuffer, MediaCodec.BufferInfo) -> Unit,
    ) {
        val buffer = ByteBuffer.allocate(BUFFER_BYTES)
        val info = MediaCodec.BufferInfo()
        while (true) {
            val next =
                extractors.indices
                    .filter { extractors[it].sampleTime >= 0 }
                    .minByOrNull { extractors[it].sampleTime } ?: break
            val extractor = extractors[next]
            buffer.clear()
            val size = extractor.readSampleData(buffer, 0)
            if (size < 0) {
                extractor.advance()
                continue
            }
            info.set(0, size, extractor.sampleTime, sampleFlags(extractor.sampleFlags))
            write(tracks[next], buffer, info)
            if (extractor.advance()) continue
            if (
                videoEndUs != null &&
                    videoEndUs > info.presentationTimeUs &&
                    extractor
                        .getTrackFormat(0)
                        .getString(MediaFormat.KEY_MIME)
                        ?.startsWith("video/") == true
            ) {
                info.set(0, 0, videoEndUs, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                write(tracks[next], buffer, info)
            }
        }
    }

    fun videoDuration(file: File): Double {
        val extractor = MediaExtractor()
        try {
            extractor.setDataSource(file.path)
            return (0 until extractor.trackCount)
                .map { extractor.getTrackFormat(it) }
                .firstOrNull {
                    it.getString(MediaFormat.KEY_MIME).orEmpty().startsWith("video/") &&
                        it.containsKey(MediaFormat.KEY_DURATION)
                }
                ?.let { it.getLong(MediaFormat.KEY_DURATION) / MICROS } ?: 0.0
        } finally {
            extractor.release()
        }
    }

    private fun sampleFlags(extractorFlags: Int): Int =
        if (extractorFlags and MediaExtractor.SAMPLE_FLAG_SYNC != 0)
            MediaCodec.BUFFER_FLAG_KEY_FRAME
        else 0

    private const val MICROS = 1_000_000.0
    private const val BUFFER_BYTES = 4 * 1024 * 1024
    private const val MOOF = 0x6D6F6F66
    private const val MDAT = 0x6D646174
}
