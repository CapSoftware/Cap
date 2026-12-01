@file:UseSerializers(InstantSerializer::class)

package so.cap.kit

import java.time.Instant
import java.util.UUID
import kotlinx.serialization.Serializable
import kotlinx.serialization.UseSerializers

@Serializable(with = RecordingTrack.Serializer::class)
enum class RecordingTrack(override val rawValue: String) : RawValue {
    VIDEO("video"),
    AUDIO("audio");

    internal object Serializer : RawValueSerializer<RecordingTrack>("RecordingTrack", entries)
}

@Serializable
data class RecordedSegment(
    val track: RecordingTrack,
    val index: Int,
    val duration: Double,
    val bytes: Long,
    val state: State = State.PENDING,
    val attempts: Int = 0,
) {
    @Serializable(with = State.Serializer::class)
    enum class State(override val rawValue: String) : RawValue {
        PENDING("pending"),
        UPLOADING("uploading"),
        UPLOADED("uploaded");

        internal object Serializer : RawValueSerializer<State>("RecordedSegment.State", entries)
    }

    val isInitialization: Boolean
        get() = index == 0

    val subpath: String
        get() = subpath(track, index)

    val fileName: String
        get() =
            if (isInitialization) "${track.rawValue}_init.mp4"
            else "${track.rawValue}_${index.toString().padStart(6, '0')}.m4s"

    companion object {
        fun subpath(track: RecordingTrack, index: Int): String =
            if (index == 0) "segments/${track.rawValue}/init.mp4"
            else "segments/${track.rawValue}/segment_${index.toString().padStart(3, '0')}.m4s"
    }
}

@Serializable
data class RecordingJob(
    val id: String = UUID.randomUUID().toString(),
    val userId: String,
    val title: String,
    val format: Format,
    val organizationId: String?,
    val folderId: String?,
    val hasAudio: Boolean,
    val createdAt: Instant = Instant.now(),
    val capId: String? = null,
    val shareUrl: String? = null,
    val phase: Phase = Phase.RECORDING,
    val segments: List<RecordedSegment> = emptyList(),
    val durationSeconds: Double? = null,
    val failure: String? = null,
) {
    @Serializable(with = Phase.Serializer::class)
    enum class Phase(override val rawValue: String) : RawValue {
        RECORDING("recording"),
        UPLOADING("uploading"),
        COMPLETING("completing"),
        COMPLETED("completed"),
        FAILED("failed");

        internal object Serializer : RawValueSerializer<Phase>("RecordingJob.Phase", entries)
    }

    @Serializable data class Format(val width: Int, val height: Int, val fps: Int)

    val tracks: List<RecordingTrack>
        get() =
            if (hasAudio) listOf(RecordingTrack.VIDEO, RecordingTrack.AUDIO)
            else listOf(RecordingTrack.VIDEO)

    val totalBytes: Long
        get() = segments.sumOf { it.bytes }

    val uploadedBytes: Long
        get() = segments.sumOf { if (it.state == RecordedSegment.State.UPLOADED) it.bytes else 0 }

    val isFinished: Boolean
        get() = phase == Phase.COMPLETED || phase == Phase.FAILED
}

object RecordingTargetPlanner {
    const val LOOKAHEAD = 8
    const val MAX_BATCH = 25
    const val RUNWAY = 3

    fun subpathsToRequest(job: RecordingJob, known: Set<String>): List<String> {
        val missing =
            job.segments.filter {
                it.state != RecordedSegment.State.UPLOADED && it.subpath !in known
            }
        var lowRunway = false
        val upcoming = mutableListOf<String>()
        if (job.phase == RecordingJob.Phase.RECORDING) {
            for (track in job.tracks) {
                val last = job.segments.filter { it.track == track }.maxOfOrNull { it.index } ?: -1
                val ahead = (last + 1..last + LOOKAHEAD).map { RecordedSegment.subpath(track, it) }
                if (ahead.take(RUNWAY).any { it !in known }) lowRunway = true
                upcoming += ahead
            }
        }
        if (missing.isEmpty() && !lowRunway) return emptyList()
        return (missing.map { it.subpath } + upcoming)
            .filter { it !in known }
            .distinct()
            .take(MAX_BATCH)
    }
}
