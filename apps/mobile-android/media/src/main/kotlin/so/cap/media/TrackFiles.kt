package so.cap.media

import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer

object TrackFiles {
    fun join(directory: File, track: SegmentTrack, out: File): Boolean {
        val initialization = File(directory, Segment(track, 0, 0.0, 0).fileName)
        if (!initialization.isFile) return false
        val segments =
            directory
                .listFiles { file ->
                    file.name.startsWith(track.label + "_") && file.name.endsWith(".m4s")
                }
                .orEmpty()
                .sortedBy { it.name }
        if (segments.isEmpty()) return false
        out.outputStream().buffered().use { output ->
            (listOf(initialization) + segments).forEach { file ->
                file.inputStream().use { it.copyTo(output) }
            }
        }
        return true
    }

    fun mux(inputs: List<File>, out: File) {
        val extractors = inputs.map { input ->
            MediaExtractor().apply { setDataSource(input.path) }
        }
        val muxer = MediaMuxer(out.path, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        try {
            val tracks = extractors.map { extractor ->
                if (extractor.trackCount == 0) throw IOException("No track in input")
                extractor.selectTrack(0)
                muxer.addTrack(extractor.getTrackFormat(0))
            }
            muxer.start()
            val buffer = ByteBuffer.allocate(BUFFER_BYTES)
            val info = MediaCodec.BufferInfo()
            while (true) {
                val next =
                    extractors.indices
                        .filter { extractors[it].sampleTime >= 0 }
                        .minByOrNull { extractors[it].sampleTime } ?: break
                val extractor = extractors[next]
                val size = extractor.readSampleData(buffer, 0)
                if (size < 0) {
                    extractor.advance()
                    continue
                }
                info.set(0, size, extractor.sampleTime, sampleFlags(extractor.sampleFlags))
                muxer.writeSampleData(tracks[next], buffer, info)
                extractor.advance()
            }
            muxer.stop()
        } finally {
            muxer.release()
            extractors.forEach { it.release() }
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
}
