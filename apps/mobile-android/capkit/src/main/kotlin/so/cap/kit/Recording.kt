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
    val problem: RecordingProblem? = null,
    val cut: RecordingCut? = null,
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

    val recordedDuration: Double?
        get() =
            segments
                .filter { it.track == RecordingTrack.VIDEO && !it.isInitialization }
                .sumOf { it.duration }
                .takeIf { it > 0 }

    val isReadyToComplete: Boolean
        get() =
            phase == Phase.UPLOADING &&
                capId != null &&
                durationSeconds != null &&
                segments.isNotEmpty() &&
                segments.all { it.state == RecordedSegment.State.UPLOADED }

    fun completion(): RecordingCompletion {
        val duration = durationSeconds
        if (duration == null || !(duration > 0)) throw RecordingException(RecordingError.Empty)
        val video = media(RecordingTrack.VIDEO)
        if (video.isEmpty()) throw RecordingException(RecordingError.Empty)
        return RecordingCompletion(duration, totalBytes, video, media(RecordingTrack.AUDIO))
    }

    private fun media(track: RecordingTrack): List<RecordingCompletion.Segment> {
        val items =
            segments.filter { it.track == track && !it.isInitialization }.sortedBy { it.index }
        val hasInitialization = segments.any { it.track == track && it.isInitialization }
        val contiguous = items.withIndex().all { (position, item) -> item.index == position + 1 }
        if ((items.isNotEmpty() && !hasInitialization) || !contiguous) {
            throw RecordingException(RecordingError.MissingSegments)
        }
        return items.map {
            val duration = if (it.duration >= 0.001) minOf(it.duration, 10.0) else 0.001
            RecordingCompletion.Segment(it.index, duration)
        }
    }
}

/** What ended a recording that nobody stopped. */
@Serializable(with = RecordingCut.Serializer::class)
enum class RecordingCut(override val rawValue: String) : RawValue {
    NO_SPACE("noSpace"),
    TIME_LIMIT("timeLimit"),
    PHONE_LOCKED("phoneLocked"),
    ENCODER_FAILED("encoderFailed"),
    WRITE_FAILED("writeFailed"),
    CAP_CLOSED("capClosed");

    internal object Serializer : RawValueSerializer<RecordingCut>("RecordingCut", entries)
}

/** What the server's answer says about a recording that didn't upload. */
@Serializable(with = RecordingProblem.Serializer::class)
enum class RecordingProblem(
    override val rawValue: String,
    val canRetry: Boolean,
    val canStartOver: Boolean,
) : RawValue {
    TEMPORARY("temporary", canRetry = true, canStartOver = false),
    CAP_GONE("capGone", canRetry = false, canStartOver = true),
    REFUSED("refused", canRetry = false, canStartOver = true),
    // A new Cap meets the same limit, but the same one goes through once there's room.
    PLAN("plan", canRetry = true, canStartOver = false),
    INCOMPLETE("incomplete", canRetry = false, canStartOver = false);

    internal object Serializer : RawValueSerializer<RecordingProblem>("RecordingProblem", entries)

    companion object {
        private const val PAYMENT_REQUIRED = 402
        private const val TOO_LARGE = 413
        private const val STORAGE_FULL = 507

        /** Null while waiting and asking again is the whole answer. */
        fun of(error: CapApiError, hasCap: Boolean): RecordingProblem? =
            when (error) {
                CapApiError.MissingSession,
                CapApiError.Offline,
                CapApiError.TimedOut,
                CapApiError.RateLimited,
                is CapApiError.Transport -> null
                is CapApiError.Server -> PLAN.takeIf { error.status == STORAGE_FULL }
                is CapApiError.UnexpectedStatus ->
                    if (error.status == PAYMENT_REQUIRED) PLAN else TEMPORARY
                CapApiError.PayloadTooLarge -> PLAN
                CapApiError.NotFound -> if (hasCap) CAP_GONE else TEMPORARY
                CapApiError.Forbidden,
                CapApiError.BadRequest,
                CapApiError.Conflict -> REFUSED
                CapApiError.Unauthorized,
                CapApiError.Cancelled,
                CapApiError.InvalidResponse -> TEMPORARY
            }

        fun of(error: UploadError): RecordingProblem? = PLAN.takeIf {
            error is UploadError.Rejected &&
                error.status in setOf(PAYMENT_REQUIRED, TOO_LARGE, STORAGE_FULL)
        }
    }
}

sealed interface RecordingError {
    data object Empty : RecordingError

    data object MissingSegments : RecordingError

    data object TooLong : RecordingError

    data object NoSpace : RecordingError

    data object CapGone : RecordingError

    data object NoAccess : RecordingError

    data object NotTaken : RecordingError

    val description: String
        get() =
            when (this) {
                Empty -> "Nothing was recorded."
                MissingSegments -> "Part of the recording is missing, so it can't be finished."
                TooLong ->
                    "Recordings on the free plan can be up to 5 minutes. " +
                        "Upgrade to Cap Pro for longer ones."
                NoSpace -> "There's no space left where this Cap is stored."
                CapGone -> "The Cap this belonged to was deleted. The recording is still here."
                NoAccess -> "You no longer have access to where this was going."
                NotTaken -> "Cap couldn't take the upload. The recording is still here."
            }
}

class RecordingException(val error: RecordingError) : Exception(error.description)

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
