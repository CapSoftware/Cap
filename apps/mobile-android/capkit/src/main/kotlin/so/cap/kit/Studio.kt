package so.cap.kit

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
data class Rgb(val red: Int, val green: Int, val blue: Int) {
    val argb: Int
        get() = (0xFF shl 24) or (red shl 16) or (green shl 8) or blue
}

@Serializable
sealed interface BackgroundSource {
    @Serializable @SerialName("none") data object None : BackgroundSource

    @Serializable @SerialName("wallpaper") data class Wallpaper(val id: String) : BackgroundSource

    @Serializable @SerialName("color") data class Color(val value: Rgb) : BackgroundSource

    @Serializable
    @SerialName("gradient")
    data class Gradient(val from: Rgb, val to: Rgb, val angle: Int = 90) : BackgroundSource
}

@Serializable
enum class AspectRatio(val ratio: Double?) {
    @SerialName("auto") AUTO(null),
    @SerialName("wide") WIDE(16.0 / 9.0),
    @SerialName("vertical") VERTICAL(9.0 / 16.0),
    @SerialName("square") SQUARE(1.0),
    @SerialName("classic") CLASSIC(4.0 / 3.0),
    @SerialName("tall") TALL(3.0 / 4.0),
}

@Serializable
data class BackgroundConfiguration(
    val source: BackgroundSource = Studio.DEFAULT_BACKGROUND,
    val padding: Double = Studio.DEFAULT_PADDING,
    val rounding: Double = Studio.DEFAULT_ROUNDING,
    val shadow: Double = Studio.DEFAULT_SHADOW,
    val device: DeviceStyle = DeviceStyle(),
)

@Serializable
enum class CameraXPosition {
    @SerialName("left") LEFT,
    @SerialName("center") CENTER,
    @SerialName("right") RIGHT,
}

@Serializable
enum class CameraYPosition {
    @SerialName("top") TOP,
    @SerialName("bottom") BOTTOM,
}

@Serializable
data class CameraPosition(
    val x: CameraXPosition = CameraXPosition.RIGHT,
    val y: CameraYPosition = CameraYPosition.BOTTOM,
)

/**
 * Where the camera sits along the room it has to move in, 0 at the left or top and 1 at the other.
 */
@Serializable data class CameraPlace(val x: Double, val y: Double)

@Serializable
enum class CameraShape {
    @SerialName("square") SQUARE,
    @SerialName("source") SOURCE,
}

@Serializable
data class CameraConfiguration(
    val hide: Boolean = false,
    val mirror: Boolean = false,
    val position: CameraPosition = CameraPosition(),
    val size: Double = Studio.DEFAULT_CAMERA_SIZE,
    val shape: CameraShape = CameraShape.SQUARE,
    val rounding: Double = Studio.ROUND_CAMERA,
    val place: CameraPlace? = null,
) {
    val spot: CameraPlace
        get() =
            place
                ?: CameraPlace(
                    when (position.x) {
                        CameraXPosition.LEFT -> 0.0
                        CameraXPosition.CENTER -> 0.5
                        CameraXPosition.RIGHT -> 1.0
                    },
                    if (position.y == CameraYPosition.TOP) 0.0 else 1.0,
                )
}

@Serializable
data class ZoomSegment(
    val start: Double,
    val end: Double,
    val amount: Double = Studio.DEFAULT_ZOOM,
    val x: Double = 0.5,
    val y: Double = 0.5,
    val suggested: Boolean = false,
    val cause: ZoomCause? = null,
) {
    val duration: Double
        get() = end - start

    fun contains(time: Double): Boolean = time >= start && time <= end
}

@Serializable
enum class ZoomCause {
    @SerialName("tap") TAP,
    @SerialName("activity") ACTIVITY,
}

@Serializable data class StudioTrack(val width: Int, val height: Int)

@Serializable
data class StudioRecording(
    val duration: Double,
    val screen: StudioTrack,
    val camera: StudioTrack? = null,
    val microphone: Boolean = false,
    val cameraOffset: Double = 0.0,
    val insets: List<InsetSpan> = emptyList(),
    val cameraDuration: Double? = null,
    val cap: CapInPicture = CapInPicture(),
    val cut: RecordingCut? = null,
) {
    /** The moment whose picture stands for the recording. */
    val cover: Double
        get() = cap.cover(duration)

    /** Where the person began to stop the recording. What follows shows them doing that. */
    val closing: Double?
        get() = cap.closing(duration)
}

@Serializable
data class StudioProject(
    val id: String,
    val title: String,
    val createdAt: Long,
    val recording: StudioRecording,
    val clips: List<EditRange> = listOf(EditRange(0.0, recording.duration)),
    val aspectRatio: AspectRatio = AspectRatio.AUTO,
    val background: BackgroundConfiguration = BackgroundConfiguration(),
    val camera: CameraConfiguration = CameraConfiguration(),
    val zoomSegments: List<ZoomSegment> = emptyList(),
    val captions: CaptionSettings = CaptionSettings(),
    val reframes: Map<SocialAspect, ReframeOverride> = emptyMap(),
    val zoomsSuggested: Boolean = false,
    val wordFixes: List<WordFix> = emptyList(),
    val hidden: List<HiddenArea> = emptyList(),
    val endConsidered: Boolean = false,
) {
    val timeline: EditTimeline
        get() = EditTimeline.arranged(recording.duration, clips)

    val showsCamera: Boolean
        get() = recording.camera != null && !camera.hide

    /**
     * The seconds at the end that show the way to Stop, unless they are too much to be only that.
     */
    private val wayToStop: EditRange?
        get() =
            recording.closing
                ?.let { EditRange(it, recording.duration) }
                ?.takeIf {
                    it.duration <= minOf(Studio.LONGEST_WAY_TO_STOP, recording.duration / 2)
                }

    /** Once, before anything is edited. The end stays in the recording and can be pulled back. */
    fun leavingOutTheEnd(): StudioProject {
        if (endConsidered) return this
        val considered = copy(endConsidered = true)
        val end = wayToStop ?: return considered
        val untouched = clips == listOf(EditRange(0.0, recording.duration))
        return if (untouched) considered.cutting(listOf(end)) else considered
    }

    fun bringingBackTheEnd(): StudioProject = wayToStop?.let { restoring(it) } ?: this

    fun insetsAt(output: Double): InsetSpan? {
        val source = timeline.sourceTime(output)
        return recording.insets.lastOrNull { it.start <= source } ?: recording.insets.firstOrNull()
    }

    fun editing(timeline: EditTimeline): StudioProject {
        val before = this.timeline
        if (before.playsSame(timeline)) return copy(clips = timeline.clips)
        return copy(
            clips = timeline.clips,
            zoomSegments =
                zoomSegments.mapNotNull { it.following(before, timeline) }.sortedBy { it.start },
        )
    }

    fun changingSpeed(clipAt: Int, speed: Double): StudioProject =
        editing(timeline.settingSpeed(clipAt, speed))

    fun changingSpeed(speed: Double): StudioProject = editing(timeline.settingSpeed(speed))

    /**
     * Plays the pauses found by [Silence] fast instead of cutting them. Zooms keep their footage.
     */
    fun speedingUpQuietParts(
        silences: List<EditRange>,
        speed: Double = Studio.QUIET_SPEED,
    ): StudioProject = editing(timeline.speedingUp(quietParts(silences), speed))

    /** The seconds [speedingUpQuietParts] would take off the edited video. */
    fun quietSecondsSaved(
        silences: List<EditRange>,
        speed: Double = Studio.QUIET_SPEED,
    ): Double =
        timeline.outputDuration - timeline.speedingUp(quietParts(silences), speed).outputDuration

    private fun quietParts(silences: List<EditRange>): List<EditRange> = silences.filter {
        it.duration >= Studio.MIN_QUIET_PART
    }

    fun cutting(ranges: List<EditRange>): StudioProject {
        if (ranges.isEmpty()) return this
        val sorted = ranges.sortedBy { it.start }
        val after =
            EditTimeline.arranged(recording.duration, clips.flatMap { subtract(it, sorted) })
        if (after.clips.isEmpty()) return this
        return editing(after)
    }

    /** Puts back what was cut out of [range], beside the footage it was cut from. */
    fun restoring(range: EditRange): StudioProject {
        val whole = EditRange(maxOf(0.0, range.start), minOf(recording.duration, range.end))
        if (whole.duration <= 0) return this
        val missing = subtract(whole, clips.sortedBy { it.start })
        if (missing.isEmpty()) return this
        return editing(EditTimeline(recording.duration, missing.fold(clips, ::joining)))
    }

    private fun joining(clips: List<EditRange>, gap: EditRange): List<EditRange> {
        val before = clips.indexOfFirst { it.end == gap.start }
        val after = clips.indexOfFirst { it.start == gap.end }
        val next = clips.toMutableList()
        when {
            before >= 0 &&
                after == before + 1 &&
                clips[after].copy(start = 0.0, end = 0.0) ==
                    clips[before].copy(start = 0.0, end = 0.0) -> {
                next[before] = clips[before].copy(end = clips[after].end)
                next.removeAt(after)
            }
            before >= 0 -> next[before] = clips[before].copy(end = gap.end)
            after >= 0 -> next[after] = clips[after].copy(start = gap.start)
            else -> {
                val place = clips.indexOfFirst { it.start > gap.start }
                next.add(if (place < 0) next.size else place, gap)
            }
        }
        return next
    }

    private fun subtract(clip: EditRange, ranges: List<EditRange>): List<EditRange> {
        val pieces = mutableListOf<EditRange>()
        var cursor = clip.start
        for (range in ranges) {
            if (range.end <= cursor || range.start >= clip.end) continue
            if (range.start > cursor) pieces += clip.copy(start = cursor, end = range.start)
            cursor = maxOf(cursor, range.end)
        }
        if (cursor < clip.end) pieces += clip.copy(start = cursor)
        return pieces
    }

    fun addingZoom(at: Double): StudioProject? {
        val length = timeline.outputDuration
        val start = at.coerceIn(0.0, maxOf(0.0, length - Studio.MIN_ZOOM))
        if (zoomSegments.any { start >= it.start && start < it.end }) return null
        val next = zoomSegments.filter { it.start > start }.minOfOrNull { it.start } ?: length
        val end = minOf(start + Studio.NEW_ZOOM_LENGTH, next)
        if (end - start < Studio.MIN_ZOOM) return null
        return copy(zoomSegments = (zoomSegments + ZoomSegment(start, end)).sortedBy { it.start })
    }

    fun movingZoom(index: Int, start: Double, end: Double): StudioProject {
        val zoom = zoomSegments.getOrNull(index) ?: return this
        val earliest = zoomSegments.getOrNull(index - 1)?.end ?: 0.0
        val latest = zoomSegments.getOrNull(index + 1)?.start ?: timeline.outputDuration
        val from = start.coerceIn(earliest, latest - Studio.MIN_ZOOM)
        val to = end.coerceIn(from + Studio.MIN_ZOOM, latest)
        return replacingZoom(index, zoom.copy(start = from, end = to))
    }

    fun replacingZoom(index: Int, zoom: ZoomSegment): StudioProject =
        copy(
            zoomSegments =
                zoomSegments.mapIndexed { position, current ->
                    if (position == index)
                        zoom.copy(
                            amount =
                                zoom.amount.coerceIn(
                                    Studio.MIN_ZOOM_AMOUNT,
                                    Studio.MAX_ZOOM_AMOUNT,
                                ),
                            x = zoom.x.coerceIn(0.0, 1.0),
                            y = zoom.y.coerceIn(0.0, 1.0),
                            suggested = false,
                        )
                    else current
                }
        )

    fun suggestingZooms(found: List<ZoomSegment>): StudioProject {
        val timeline = timeline
        val placed = zoomSegments.filterNot { it.suggested }.toMutableList()
        for (zoom in found) {
            val start = timeline.outputTime(zoom.start)
            val end = timeline.outputTime(zoom.end)
            if (end - start < Studio.MIN_ZOOM) continue
            if (placed.any { start < it.end && it.start < end }) continue
            placed += zoom.copy(start = start, end = end, suggested = true)
        }
        return copy(zoomSegments = placed.sortedBy { it.start })
    }

    fun keepingZoom(index: Int): StudioProject =
        copy(
            zoomSegments =
                zoomSegments.mapIndexed { position, zoom ->
                    if (position == index) zoom.copy(suggested = false) else zoom
                }
        )

    fun deletingZoom(index: Int): StudioProject =
        copy(zoomSegments = zoomSegments.filterIndexed { position, _ -> position != index })
}

private fun ZoomSegment.following(before: EditTimeline, after: EditTimeline): ZoomSegment? {
    val pieces = mutableListOf<EditRange>()
    before.clips.zip(before.outputStarts).forEach { (clip, clipStart) ->
        val from = maxOf(start, clipStart)
        val to = minOf(end, clipStart + clip.outputDuration)
        if (to <= from) return@forEach
        val sourceFrom = clip.start + (from - clipStart) * clip.speed
        val sourceTo = clip.start + (to - clipStart) * clip.speed
        after.clips.zip(after.outputStarts).forEach { (kept, keptStart) ->
            val keptFrom = maxOf(sourceFrom, kept.start)
            val keptTo = minOf(sourceTo, kept.end)
            if (keptTo > keptFrom) {
                pieces +=
                    EditRange(
                        keptStart + (keptFrom - kept.start) / kept.speed,
                        keptStart + (keptTo - kept.start) / kept.speed,
                    )
            }
        }
    }
    val runs = mutableListOf<EditRange>()
    for (piece in pieces.sortedBy { it.start }) {
        val last = runs.lastOrNull()
        if (last != null && piece.start - last.end < Studio.JOIN_TOLERANCE) {
            runs[runs.lastIndex] = EditRange(last.start, maxOf(last.end, piece.end))
        } else {
            runs += piece
        }
    }
    val run = runs.maxByOrNull { it.duration } ?: return null
    if (run.duration < Studio.MIN_ZOOM) return null
    return copy(start = run.start, end = run.end)
}

object Studio {
    const val DEFAULT_PADDING = 8.0
    const val DEFAULT_ROUNDING = 12.0
    const val DEFAULT_SHADOW = 50.0
    const val DEFAULT_CAMERA_SIZE = 30.0
    const val ROUND_CAMERA = 100.0
    const val SQUARE_CAMERA = 25.0
    const val DEFAULT_ZOOM = 1.5
    const val MIN_ZOOM_AMOUNT = 1.0
    const val MAX_ZOOM_AMOUNT = 4.5
    const val NEW_ZOOM_LENGTH = 2.0
    const val MIN_ZOOM = 0.5
    const val QUIET_SPEED = 4.0
    const val MIN_QUIET_PART = 0.5
    const val LONGEST_WAY_TO_STOP = 10.0
    val SPEEDS: List<Double> = listOf(0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0)
    internal const val JOIN_TOLERANCE = 1e-6

    val GRADIENT_PRESETS: List<BackgroundSource.Gradient> =
        listOf(
                Rgb(15, 52, 67) to Rgb(52, 232, 158),
                Rgb(34, 193, 195) to Rgb(253, 187, 45),
                Rgb(29, 253, 251) to Rgb(195, 29, 253),
                Rgb(69, 104, 220) to Rgb(176, 106, 179),
                Rgb(106, 130, 251) to Rgb(252, 92, 125),
                Rgb(131, 58, 180) to Rgb(253, 29, 29),
                Rgb(249, 212, 35) to Rgb(255, 78, 80),
                Rgb(255, 94, 0) to Rgb(255, 42, 104),
                Rgb(255, 0, 150) to Rgb(0, 204, 255),
                Rgb(0, 242, 96) to Rgb(5, 117, 230),
                Rgb(238, 205, 163) to Rgb(239, 98, 159),
                Rgb(44, 62, 80) to Rgb(52, 152, 219),
                Rgb(168, 239, 255) to Rgb(238, 205, 163),
                Rgb(74, 0, 224) to Rgb(143, 0, 255),
                Rgb(252, 74, 26) to Rgb(247, 183, 51),
                Rgb(0, 255, 255) to Rgb(255, 20, 147),
                Rgb(255, 127, 0) to Rgb(255, 255, 0),
                Rgb(255, 0, 255) to Rgb(0, 255, 0),
            )
            .map { (from, to) -> BackgroundSource.Gradient(from, to, 135) }

    val COLORS: List<Rgb> =
        listOf(
            Rgb(0xFF, 0x00, 0x00),
            Rgb(0xFF, 0x45, 0x00),
            Rgb(0xFF, 0x8C, 0x00),
            Rgb(0xFF, 0xD7, 0x00),
            Rgb(0xFF, 0xFF, 0x00),
            Rgb(0xAD, 0xFF, 0x2F),
            Rgb(0x32, 0xCD, 0x32),
            Rgb(0x00, 0x80, 0x00),
            Rgb(0x00, 0xCE, 0xD1),
            Rgb(0x47, 0x85, 0xFF),
            Rgb(0x00, 0x00, 0xFF),
            Rgb(0x4B, 0x00, 0x82),
            Rgb(0x80, 0x00, 0x80),
            Rgb(0xA9, 0xA9, 0xA9),
            Rgb(0xFF, 0xFF, 0xFF),
            Rgb(0x00, 0x00, 0x00),
        )

    const val SKY_WALLPAPER_ID = "design/sky"
    const val DUSK_WALLPAPER_ID = "design/dusk"
    const val PAPER_WALLPAPER_ID = "design/paper"
    const val INK_WALLPAPER_ID = "design/ink"
    const val MINT_WALLPAPER_ID = "design/mint"
    const val SAND_WALLPAPER_ID = "design/sand"

    val SKY_WALLPAPER = BackgroundSource.Wallpaper(SKY_WALLPAPER_ID)
    val DUSK_WALLPAPER = BackgroundSource.Wallpaper(DUSK_WALLPAPER_ID)
    val PAPER_WALLPAPER = BackgroundSource.Wallpaper(PAPER_WALLPAPER_ID)
    val INK_WALLPAPER = BackgroundSource.Wallpaper(INK_WALLPAPER_ID)
    val MINT_WALLPAPER = BackgroundSource.Wallpaper(MINT_WALLPAPER_ID)
    val SAND_WALLPAPER = BackgroundSource.Wallpaper(SAND_WALLPAPER_ID)

    val WALLPAPER_PRESETS: List<BackgroundSource.Wallpaper> =
        listOf(
            SKY_WALLPAPER,
            DUSK_WALLPAPER,
            PAPER_WALLPAPER,
            INK_WALLPAPER,
            MINT_WALLPAPER,
            SAND_WALLPAPER,
        )

    val DEFAULT_BACKGROUND: BackgroundSource = SKY_WALLPAPER
}
