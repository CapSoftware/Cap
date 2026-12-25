package so.cap.mobile.features.studio

import android.graphics.Bitmap
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.core.graphics.scale
import java.io.IOException
import java.util.UUID
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.EditRange
import so.cap.kit.HiddenArea
import so.cap.kit.HideBox
import so.cap.kit.HideColor
import so.cap.kit.HideEarlier
import so.cap.kit.HideFollowing
import so.cap.kit.HideFrames
import so.cap.kit.HideStyle
import so.cap.kit.Hiding
import so.cap.kit.LumaFrame
import so.cap.kit.Rgb
import so.cap.kit.StudioProject
import so.cap.kit.TextLines
import so.cap.kit.changingHidden
import so.cap.kit.hiding
import so.cap.kit.trimmingHidden
import so.cap.kit.unhiding

/**
 * Whether Studio offers to hide things. Off until a cover can be trusted on a list that moves fast,
 * where it can still slip to the next row. A video that already hides something keeps its covers,
 * and the tool to change them.
 */
internal const val OFFERS_HIDE = false

/** The stretch of the recording in which an area has been followed so far. */
class HideProgress(val area: String, start: Double) {
    var range by mutableStateOf(EditRange(start, start))
        internal set
}

/** What the timeline shows about hidden areas beyond the areas themselves. */
class HideHints {
    var following: HideProgress? by mutableStateOf(null)
        internal set

    /** Where the same thing was already on screen before its area starts, by area. */
    val earlier = mutableStateMapOf<String, HideEarlier>()
}

/** Hiding private things in the open project: what is picked, being drawn and being followed. */
class HideModel(
    private val editor: StudioEditorModel,
    private val frames: HideFrames,
    private val scope: CoroutineScope,
) {
    private class Following(val asked: HiddenArea, val job: Job)

    val selected: String?
        get() = current?.id

    /** Text in the paused picture, for snapping to and for hiding with one tap. */
    var lines: List<HideBox> by mutableStateOf(emptyList())
        private set

    private val hints = editor.hideHints
    private val lookingBack = mutableMapOf<String, Job>()
    private val unfollowed = mutableStateMapOf<String, HiddenArea>()
    private var following: Following? = null
    private var still: StillFrame? by mutableStateOf(null)

    // Read once for each paused picture: the colour is picked again on every step of a drag.
    private var pixels = IntArray(0)
        get() {
            val picture = still?.image ?: return field
            if (field.isEmpty()) {
                field = IntArray(picture.width * picture.height)
                picture.readPixels(field)
            }
            return field
        }

    private var reading: Job? = null
    private var drawing: HiddenArea? = null

    val areas: List<HiddenArea>
        get() = editor.project.hidden

    val current: HiddenArea?
        get() = (editor.selection as? TimelineSelection.Hidden)?.let { areas.getOrNull(it.index) }

    /** The recorded moment the paused picture shows, which is what the person is pointing at. */
    val time: Double
        get() = still?.time ?: editor.playheadSource

    fun shown(area: HiddenArea): HideBox? = area.coverOver(time, time)?.takeIf { it.visible }

    fun select(id: String?) {
        val index = areas.indexOfFirst { it.id == id }
        editor.select(if (index < 0) TimelineSelection.Nothing else TimelineSelection.Hidden(index))
    }

    /** The first moment in the edit where [area] should be looked at because it got lost there. */
    fun lostAt(area: HiddenArea): Double? =
        area.lost.firstNotNullOfOrNull { gap -> firstPlayed(gap.start, gap.end) }

    /** Whether [area] is lost in the picture on show. */
    fun isLostHere(area: HiddenArea): Boolean =
        area.lost.any { time >= it.start - Hiding.SAME_MOMENT && time <= it.end }

    private fun firstPlayed(from: Double, to: Double): Double? =
        editor.timeline.clips
            .filter { it.start < to && it.end > from }
            .minOfOrNull { editor.timeline.outputTime(maxOf(it.start, from)) }

    fun look(next: StillFrame?) {
        if (next === still) return
        still = next
        pixels = IntArray(0)
        reading?.cancel()
        if (next == null) return
        reading = scope.launch {
            lines = withContext(Dispatchers.Default) { TextLines.find(next.luma()) }
        }
    }

    fun draw(box: HideBox) {
        val moment = time
        val area =
            drawing
                ?: HiddenArea(
                        id = UUID.randomUUID().toString(),
                        start = moment,
                        end = editor.project.recording.duration,
                        keys = emptyList(),
                        style = style,
                        color = color,
                        colorChosen = colorChosen,
                    )
                    .also { drawing = it }
        adjust(editor.history.current.hiding(area.placing(moment, box).coloured(box)))
        select(area.id)
    }

    fun move(id: String, box: HideBox) = place(id) { it.moving(time, box).coloured(box) }

    fun resize(id: String, box: HideBox) = place(id) { it.resizing(time, box).coloured(box) }

    private fun place(id: String, change: (HiddenArea) -> HiddenArea) {
        hints.earlier.remove(id)
        lookingBack.remove(id)?.cancel()
        adjust(editor.history.current.changingHidden(id, change))
    }

    private fun adjust(next: StudioProject) {
        stopFollowing()
        editor.adjust(next)
    }

    fun finish() {
        drawing = null
        editor.finishAdjusting()
        follow()
    }

    fun hide(box: HideBox) {
        draw(box)
        finish()
    }

    fun remove(id: String) {
        select(null)
        change(editor.project.unhiding(id))
    }

    // What was chosen last is what the next area starts with.
    private var style by mutableStateOf(areas.lastOrNull()?.style ?: HideStyle.BLUR)
    private var color = areas.lastOrNull()?.color ?: Rgb(0, 0, 0)
    private var colorChosen = areas.lastOrNull()?.colorChosen ?: false

    fun restyle(id: String, next: HideStyle) {
        style = next
        change(id) { area -> area.copy(style = next).coloured(area.boxAt(time)) }
    }

    /** Null goes back to matching what is around the area. */
    fun recolour(id: String, chosen: Rgb?) {
        colorChosen = chosen != null
        if (chosen != null) color = chosen
        change(id) { area ->
            area
                .copy(colorChosen = chosen != null, color = chosen ?: area.color)
                .coloured(area.boxAt(time))
        }
    }

    fun startHere(id: String) = trim(id) { time to it.end }

    fun endHere(id: String) = trim(id) { it.start to time }

    fun hideThroughout(id: String) = trim(id) { 0.0 to editor.project.recording.duration }

    private fun trim(id: String, range: (HiddenArea) -> Pair<Double, Double>) {
        val area = areas.firstOrNull { it.id == id } ?: return
        val (start, end) = range(area)
        change(editor.project.trimmingHidden(id, start, end))
    }

    private fun change(id: String, next: (HiddenArea) -> HiddenArea) =
        change(editor.project.changingHidden(id, next))

    private fun change(next: StudioProject) {
        editor.change(next)
        follow()
    }

    /** Gets the frames from here on ready, so that following is quick once something is drawn. */
    fun prepare() = frames.prepare(time)

    /** Nothing more is going to be drawn for now. */
    fun rest() {
        if (following == null) frames.release()
    }

    /** Follows whatever in the project has not been followed yet, one area after another. */
    fun follow() {
        val waiting = areas.filter { it.needsFollowing && unfollowed[it.id] != it }
        val now = following
        if (now != null) {
            if (waiting.any { it == now.asked }) return
            stopFollowing()
        }
        val area = waiting.firstOrNull() ?: return
        val progress = HideProgress(area.id, area.placedKeys.first().time)
        val job = scope.launch {
            val telling = launch {
                delay(WORTH_SHOWING_MILLIS)
                hints.following = progress
            }
            try {
                val path =
                    withContext(Dispatchers.Default) {
                        HideFollowing.follow(area, frames) { progress.range = it }
                    }
                following = null
                editor.amend { project ->
                    project.changingHidden(area.id) {
                        if (it.matches(area)) it.following(EditRange(area.start, area.end), path)
                        else it
                    }
                }
                lookBack(area)
            } catch (_: IOException) {
                following = null
                unfollowed[area.id] = area
            }
            telling.cancel()
            hints.following = null
            follow()
        }
        following = Following(area, job)
    }

    /** Looks for the same thing before the area starts, which nothing has to wait for. */
    private fun lookBack(area: HiddenArea) {
        lookingBack.remove(area.id)?.cancel()
        lookingBack[area.id] = scope.launch {
            try {
                withContext(Dispatchers.Default) { HideFollowing.earlier(area, frames) }
                    ?.takeIf { areas.any { it.matches(area) } }
                    ?.let { found(area, it) }
            } catch (_: IOException) {
                return@launch
            }
            if (editor.tool == StudioEditorModel.Tool.HIDE) prepare() else rest()
        }
    }

    /** What showed for long is offered on the timeline, and what showed briefly is just hidden. */
    private fun found(area: HiddenArea, earlier: HideEarlier) {
        if (!earlier.isBrief(area)) {
            hints.earlier[area.id] = earlier
            return
        }
        editor.amend { project ->
            project.changingHidden(area.id) {
                if (it.matches(area)) it.startingEarlier(earlier) else it
            }
        }
    }

    private fun stopFollowing() {
        following?.job?.cancel()
        following = null
        hints.following = null
    }

    fun couldNotFollow(area: HiddenArea): Boolean = unfollowed[area.id] == area

    /** Waits until everything has been followed, and says whether it all could be. */
    suspend fun followed() {
        follow()
        while (true) (following ?: break).job.join()
        lookingBack.values.toList().joinAll()
    }

    private fun HiddenArea.coloured(box: HideBox): HiddenArea =
        if (style != HideStyle.SOLID || colorChosen) this
        else copy(color = colourAround(box) ?: color)

    /** What a solid box here has to look like to blend in. */
    fun colourAround(box: HideBox): Rgb? =
        still?.image?.let { HideColor.around(pixels, it.width, it.height, box) }

    private fun StillFrame.luma(): LumaFrame {
        val picture = image.asAndroidBitmap()
        val scale = LINES_EDGE.toFloat() / minOf(picture.width, picture.height)
        val width = (picture.width * scale).roundToInt()
        val height = (picture.height * scale).roundToInt()
        val small: Bitmap = picture.scale(width, height)
        val pixels = IntArray(width * height)
        small.getPixels(pixels, 0, width, 0, 0, width, height)
        val luma =
            ByteArray(pixels.size) { index ->
                val pixel = pixels[index]
                val red = (pixel shr 16) and 0xFF
                val green = (pixel shr 8) and 0xFF
                ((red * 77 + green * 150 + (pixel and 0xFF) * 29) shr 8).toByte()
            }
        return LumaFrame(time, width, height, luma)
    }

    private companion object {
        const val LINES_EDGE = 360
        const val WORTH_SHOWING_MILLIS = 120L
    }
}
