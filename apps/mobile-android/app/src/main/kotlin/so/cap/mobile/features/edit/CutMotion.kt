package so.cap.mobile.features.edit

import androidx.compose.animation.core.animate
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import so.cap.kit.CutSeam
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.kit.FilmFold
import so.cap.mobile.designsystem.CapMotion

/**
 * One cut closing, or opening again. The film, its sound, the ruler, the marks, the white frame and
 * the numbers are all drawn from here, so they are one movement.
 */
@Stable
internal class CutMotion(private val model: EditorModel) {
    private var film by mutableStateOf(FilmFold(model.timeline, model.outputTime))
    private var moved by mutableDoubleStateOf(1.0)
    private var active: EditRange? = model.framed
    private var marks: List<CutSeam> = model.seams

    /** What the white frame was around before this change. */
    var framedBefore: EditRange? = null
        private set

    /** The marks this change takes away. */
    var marksBefore: List<CutSeam> = emptyList()
        private set

    val fold: FilmFold
        get() = model.trimPreview?.let { FilmFold(it, model.outputTime) } ?: film

    val progress: Double
        get() = if (model.isTrimming) 1.0 else moved

    val isMoving: Boolean
        get() = !model.isTrimming && moved < 1.0

    val hand: Double
        get() = if (isMoving && !model.isScrubbing) film.hand(moved) else model.outputTime

    val length: Double
        get() = if (isMoving) film.length(moved) else model.displayedTimeline.outputDuration

    /** Starts from what is on screen, so an undo in the middle of a cut turns it around. */
    fun follow() {
        val timeline = model.timeline
        if (!model.isTrimming && film.timeline != timeline) {
            if (timeline.sourceDuration != film.timeline.sourceDuration) {
                film = FilmFold(timeline, model.outputTime)
                moved = 1.0
            } else {
                changeTo(timeline, if (moved < 1.0) film.hand(moved) else model.leftAt)
            }
        }
        active = model.framed
        marks = model.seams
    }

    private fun changeTo(timeline: EditTimeline, hand: Double) {
        if (moved == 1.0) framedBefore = active
        marksBefore = marks.filter { mark -> model.seams.none { it.removed == mark.removed } }
        film = film.towards(timeline, model.outputTime, moved, hand)
        moved = 0.0
    }

    /** The finger let go of an end at [time], with [trimmed] on screen. */
    fun letGo(trimmed: EditTimeline, time: Double) {
        film = FilmFold(trimmed, time)
        moved = 1.0
        changeTo(model.timeline, time)
    }

    suspend fun finish(isStill: Boolean) {
        if (!isStill && moved < 1.0) {
            animate(0f, 1f, animationSpec = CapMotion.smooth()) { value, _ ->
                moved = value.toDouble().coerceAtMost(LAST)
            }
        }
        moved = 1.0
    }

    private companion object {
        /** The spring swings past its end by a hair, and only [finish] may say it is over. */
        const val LAST = 0.9999
    }
}

private val EditorModel.framed: EditRange?
    get() = activePart?.let { displayedTimeline.clips.getOrNull(it) }

/** Goes before everything that draws from [motion], so all of it starts in the same frame. */
@Composable
internal fun FollowCuts(model: EditorModel, motion: CutMotion, isStill: Boolean) {
    val released = remember(motion) { Released() }
    val trim = model.trimPreview
    val timeline = model.timeline
    val last = released.trimmed
    if (trim != null) {
        released.trimmed = trim
        released.time = model.outputTime
    } else if (last != null) {
        motion.letGo(last, released.time)
        released.trimmed = null
    }
    motion.follow()
    LaunchedEffect(motion, timeline, trim == null) { if (trim == null) motion.finish(isStill) }
}

private class Released {
    var trimmed: EditTimeline? = null
    var time = 0.0
}
