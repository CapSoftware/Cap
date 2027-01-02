package so.cap.kit

import java.util.Locale
import kotlin.math.ceil

/** Playlists that play a recording from the parts it was recorded in. */
internal object RecordingPlaylist {
    fun track(segments: List<RecordedSegment>): String {
        val parts = segments.filterNot { it.isInitialization }.sortedBy { it.index }
        val longest = ceil(parts.maxOf { it.duration }).toInt().coerceAtLeast(1)
        return buildString {
            appendLine("#EXTM3U")
            appendLine("#EXT-X-VERSION:7")
            appendLine("#EXT-X-TARGETDURATION:$longest")
            appendLine("#EXT-X-MEDIA-SEQUENCE:${parts.first().index}")
            appendLine("#EXT-X-PLAYLIST-TYPE:VOD")
            segments
                .firstOrNull { it.isInitialization }
                ?.let { appendLine("#EXT-X-MAP:URI=\"${it.fileName}\"") }
            for (part in parts) {
                appendLine(String.format(Locale.ROOT, "#EXTINF:%.6f,", part.duration))
                appendLine(part.fileName)
            }
            appendLine("#EXT-X-ENDLIST")
        }
    }

    fun film(job: RecordingJob, tracks: List<RecordingTrack>): String {
        val seconds = job.durationSeconds?.takeIf { it > 0 } ?: 1.0
        val bandwidth = (job.totalBytes * 8 / seconds).toLong().coerceAtLeast(1)
        val hasSound = RecordingTrack.AUDIO in tracks
        return buildString {
            appendLine("#EXTM3U")
            appendLine("#EXT-X-VERSION:7")
            appendLine("#EXT-X-INDEPENDENT-SEGMENTS")
            if (hasSound) {
                appendLine(
                    "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"sound\",NAME=\"Sound\"," +
                        "DEFAULT=YES,AUTOSELECT=YES,URI=\"${RecordingTrack.AUDIO.rawValue}.m3u8\""
                )
            }
            append("#EXT-X-STREAM-INF:BANDWIDTH=$bandwidth")
            append(",RESOLUTION=${job.format.width}x${job.format.height}")
            append(",FRAME-RATE=${job.format.fps}")
            appendLine(if (hasSound) ",AUDIO=\"sound\"" else "")
            appendLine("${RecordingTrack.VIDEO.rawValue}.m3u8")
        }
    }
}
