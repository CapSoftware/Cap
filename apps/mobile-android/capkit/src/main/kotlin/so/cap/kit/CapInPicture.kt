package so.cap.kit

import kotlin.math.max
import kotlin.math.min
import kotlinx.serialization.Serializable

/** A part of the recorded picture, in fractions of its width and height. */
@Serializable
data class PictureArea(
    val left: Double,
    val top: Double,
    val right: Double,
    val bottom: Double,
) {
    companion object {
        val WHOLE = PictureArea(0.0, 0.0, 1.0, 1.0)

        /** [bounds] on a [width] by [height] display that was fitted into the middle of [track]. */
        fun of(bounds: OverlayBounds, width: Int, height: Int, track: StudioTrack): PictureArea {
            val scale = min(track.width.toDouble() / width, track.height.toDouble() / height)
            val wide = width * scale / track.width
            val tall = height * scale / track.height
            fun across(x: Int) = ((1 - wide) / 2 + wide * x / width).coerceIn(0.0, 1.0)
            fun down(y: Int) = ((1 - tall) / 2 + tall * y / height).coerceIn(0.0, 1.0)
            return PictureArea(
                across(bounds.left),
                down(bounds.top),
                across(bounds.right),
                down(bounds.bottom),
            )
        }
    }
}

/** Cap's floating controls covering [area], with the card that holds Stop [open] or not. */
@Serializable
data class ControlsSpan(
    val start: Double,
    val end: Double,
    val area: PictureArea,
    val open: Boolean = false,
)

/** When Cap itself was in the picture, in seconds of the recording. */
@Serializable
data class CapInPicture(
    val screens: List<EditRange> = emptyList(),
    val controls: List<ControlsSpan> = emptyList(),
) {
    /** The first moment that shows something other than Cap, or the start if there is none. */
    fun cover(duration: Double): Double {
        var from = 0.0
        for (screen in screens.sortedBy { it.start }) {
            if (screen.start - from >= LONG_ENOUGH) return from
            from = max(from, screen.end)
        }
        return if (duration - from >= LONG_ENOUGH) from else 0.0
    }

    /**
     * Where the way to the Stop button began: the card with it opened, or Cap came back to the
     * front. Null if the recording was stopped some other way.
     */
    fun closing(duration: Double): Double? {
        val last = duration - LONG_ENOUGH
        val card = controls.lastOrNull { it.open && it.end >= last }?.start
        val screen = screens.lastOrNull { it.start > 0 && it.end >= last }?.start
        return listOfNotNull(card, screen).minOrNull()
    }

    /**
     * What is Cap's between [from] and [to] and so says nothing about the recording. Someone who
     * never left Cap is showing Cap, so then only the controls are.
     */
    fun covered(from: Double, to: Double, duration: Double): List<PictureArea> {
        fun during(start: Double, end: Double) = start < to + SLACK && end > from - SLACK
        val shows = screens.sumOf { it.duration } < duration - LONG_ENOUGH
        if (shows && screens.any { during(it.start, it.end) }) return listOf(PictureArea.WHOLE)
        return controls.filter { during(it.start, it.end) }.map { it.area }
    }

    /** The same, cut to a recording that turned out [duration] long. */
    fun within(duration: Double): CapInPicture =
        CapInPicture(
            screens.filter { it.start < duration }.map { it.copy(end = min(it.end, duration)) },
            controls.filter { it.start < duration }.map { it.copy(end = min(it.end, duration)) },
        )

    private companion object {
        const val LONG_ENOUGH = 0.5
        const val SLACK = 0.3
    }
}

/** Collects [CapInPicture] while recording. */
class CapInPictureLog {
    private class Open<T>(val since: Double, val what: T)

    private val screens = mutableListOf<EditRange>()
    private val controls = mutableListOf<ControlsSpan>()
    private var screen: Open<Unit>? = null
    private var control: Open<Pair<PictureArea, Boolean>>? = null

    @Synchronized
    fun screen(shows: Boolean, at: Double) {
        if (shows == (screen != null)) return
        screen?.let { if (at > it.since) screens += EditRange(it.since, at) }
        screen = if (shows) Open(at, Unit) else null
    }

    @Synchronized
    fun controls(area: PictureArea?, open: Boolean, at: Double) {
        val next = area?.let { it to open }
        if (next == control?.what) return
        control?.let { if (at > it.since) controls += it.span(at) }
        control = next?.let { Open(at, it) }
    }

    /** Whether Cap was what the phone showed [at] a moment that has been recorded. */
    fun showsCap(at: Double): Boolean = sofar().screens.any { at in it.start..it.end }

    /**
     * What is known now. What is still going on has no end yet, so [CapInPicture.within] has to
     * give it the recording's.
     */
    @Synchronized
    fun sofar(): CapInPicture =
        CapInPicture(
            screens + listOfNotNull(screen?.let { EditRange(it.since, Double.MAX_VALUE) }),
            controls + listOfNotNull(control?.span(Double.MAX_VALUE)),
        )

    private fun Open<Pair<PictureArea, Boolean>>.span(end: Double) =
        ControlsSpan(since, end, what.first, what.second)
}

/**
 * Chooses which of a recording's pieces to take its picture from: the last one to begin early on,
 * but never one that begins with Cap itself if there is a better one, however late that is.
 */
class PictureChoice {
    private var found = false

    fun takes(startsAt: Double, showsCap: Boolean): Boolean {
        val early = startsAt < EARLY
        val takes = if (showsCap) early && !found else early || !found
        if (!showsCap) found = true
        return takes
    }

    private companion object {
        const val EARLY = 4.0
    }
}
