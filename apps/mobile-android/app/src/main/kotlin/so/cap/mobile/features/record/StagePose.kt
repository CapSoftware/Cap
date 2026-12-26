package so.cap.mobile.features.record

import androidx.compose.animation.core.Animatable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.util.lerp
import kotlin.math.min
import so.cap.mobile.designsystem.CapMotion

/** The shapes the one object on this screen takes, from dial to viewfinder to finished picture. */
internal enum class StageForm {
    Dial,
    Finder,
    FinderCounting,
    FinderLive,
    Ring,
    Picture,
}

/** Where things may go. Measured from the window, never from what a mode happens to show. */
internal data class StageSpace(
    val density: Float,
    val top: Float,
    val area: Rect,
    val info: Float,
    val beside: Rect?,
    val pictureTop: Float,
) {
    private val seatSize = min(min(area.width, area.height), DIAL * density)

    val seat: Rect = Rect(area.center, seatSize / 2f)

    /** What a recording leaves empty: beside the dial on a wide screen, above it on a tall one. */
    val clear: Rect = beside ?: Rect(0f, 0f, area.left + area.right, seat.top)

    /** Where the dial was, or higher up when the lines under it would leave it too small there. */
    private val ring: Rect
        get() {
            val floor = info - 12f * density
            val inPlace = min(seatSize, (floor - seat.center.y) * 2f)
            val room = min(seatSize, floor - pictureTop).coerceAtLeast(1f)
            if (inPlace >= room * .5f) return Rect(seat.center, inPlace / 2f)
            return Rect(Offset(seat.center.x, (pictureTop + floor) / 2f), room / 2f)
        }

    fun finder(aspect: Float, live: Boolean): Rect {
        val from = if (live) top + 12f * density else area.top
        val room = Rect(area.left, from, area.right, area.bottom)
        return room.fit(aspect, room.width, room.height)
    }

    private fun picture(aspect: Float): Rect {
        val room = Rect(area.left, pictureTop, area.right, info - 20f * density)
        return room.fit(aspect, room.width, min(room.height, 440f * density))
    }

    fun pose(form: StageForm, finderAspect: Float, pictureAspect: Float): StagePose =
        when (form) {
            StageForm.Dial ->
                StagePose(seat, seat.width / 2f, seat.inner(), seat.width, seat.center, 1f)
            StageForm.Finder,
            StageForm.FinderCounting,
            StageForm.FinderLive -> {
                val frame = finder(finderAspect, live = form != StageForm.Finder)
                val counting = form == StageForm.FinderCounting
                StagePose(
                    frame,
                    28f * density,
                    seat.inner(),
                    seat.width,
                    if (counting) frame.center
                    else Offset(frame.center.x, frame.top + 34f * density),
                    if (counting) 1f else DOCKED,
                    dial = 0f,
                    caption = if (counting) 0f else 1f,
                    docked = if (counting) 0f else 1f,
                )
            }
            StageForm.Ring -> {
                val inner = ring.inner()
                StagePose(
                    ring,
                    ring.width / 2f,
                    inner,
                    inner.width / 2f,
                    Offset(inner.center.x, inner.bottom - inner.height * .17f),
                    DOCKED,
                    caption = 0f,
                    docked = 1f,
                )
            }
            StageForm.Picture -> {
                val frame = picture(pictureAspect)
                StagePose(
                    frame,
                    20f * density,
                    frame,
                    20f * density,
                    Offset(frame.left + 34f * density, frame.bottom - 22f * density),
                    CORNER,
                    dial = 0f,
                    caption = 0f,
                    docked = 1f,
                )
            }
        }

    private fun Rect.inner(): Rect = Rect(center, width * .375f)

    private fun Rect.fit(aspect: Float, maxWidth: Float, maxHeight: Float): Rect {
        val height = min(maxHeight, maxWidth / aspect).coerceAtLeast(1f)
        return Rect(
            Offset(center.x - height * aspect / 2f, center.y - height / 2f),
            Size(height * aspect, height),
        )
    }

    companion object {
        const val DIAL = 392f
        const val DOCKED = .27f
        const val CORNER = .155f
    }
}

internal data class StagePose(
    val frame: Rect,
    val radius: Float,
    val picture: Rect,
    val pictureRadius: Float,
    val number: Offset,
    val numberScale: Float,
    val dial: Float = 1f,
    val caption: Float = 1f,
    val docked: Float = 0f,
)

internal fun lerp(from: StagePose, to: StagePose, share: Float): StagePose =
    StagePose(
        lerp(from.frame, to.frame, share),
        lerp(from.radius, to.radius, share),
        lerp(from.picture, to.picture, share),
        lerp(from.pictureRadius, to.pictureRadius, share),
        lerp(from.number, to.number, share),
        lerp(from.numberScale, to.numberScale, share),
        lerp(from.dial, to.dial, share).coerceIn(0f, 1f),
        lerp(from.caption, to.caption, share).coerceIn(0f, 1f),
        lerp(from.docked, to.docked, share).coerceIn(0f, 1f),
    )

/** Read while laying out and drawing only, so moving between forms never recomposes. */
@Stable
internal class StageMotion(form: StageForm) {
    private var from by mutableStateOf<StagePose?>(null)
    private var finderAspect by mutableStateOf(9f / 16f)
    private val progress = Animatable(1f)

    var form by mutableStateOf(form)
        private set

    var space by mutableStateOf<StageSpace?>(null)

    /** Where this space starts on the screen. */
    var origin by mutableStateOf(Offset.Zero)
    var pictureAspect by mutableStateOf(9f / 19.5f)

    val settled: Boolean
        get() = progress.value == 1f

    fun turned(landscape: Boolean) {
        finderAspect = if (landscape) 16f / 9f else 9f / 16f
    }

    fun pose(): StagePose? {
        val space = space ?: return null
        val target = space.pose(form, finderAspect, pictureAspect)
        val start = from ?: return target
        return lerp(start, target, progress.value)
    }

    fun live(): Rect? = space?.finder(finderAspect, live = true)

    suspend fun become(next: StageForm, still: Boolean) {
        if (next == form) return
        from = pose()
        progress.snapTo(if (still) 1f else 0f)
        form = next
        if (!still) progress.animateTo(1f, CapMotion.gentle())
        from = null
    }
}
