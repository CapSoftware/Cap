package so.cap.mobile.features.screenshot

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector3D
import androidx.compose.animation.core.TwoWayConverter
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.round
import so.cap.kit.AnnotationPoint
import so.cap.mobile.designsystem.CapMotion

data class ShotView(val x: Float, val y: Float, val scale: Float)

// Where the picture is on the stage. It is measured from the picture's own corner, so a frame or a
// crop can change around it without the picture jumping.
class ScreenshotViewport {
    private val view = Animatable(ShotView(0f, 0f, 1f), CONVERTER, THRESHOLD)
    private var content = Rect.Zero
    private var margin = 0f
    private var zoomed = false

    var stage by mutableStateOf(Size.Zero)
        private set

    val value: ShotView
        get() = view.value

    val scale: Float
        get() = view.value.scale

    val moving: Boolean
        get() = view.isRunning

    fun toStage(x: Double, y: Double): Offset =
        Offset(value.x + (x * scale).toFloat(), value.y + (y * scale).toFloat())

    fun toStage(point: AnnotationPoint): Offset = toStage(point.x, point.y)

    fun toPicture(point: Offset): AnnotationPoint =
        AnnotationPoint(
            ((point.x - value.x) / scale).toDouble(),
            ((point.y - value.y) / scale).toDouble(),
        )

    fun seen(): Rect =
        Rect(
            -value.x / scale,
            -value.y / scale,
            (stage.width - value.x) / scale,
            (stage.height - value.y) / scale,
        )

    val pannable: Boolean
        get() = content.width * scale > stage.width + 1 || content.height * scale > stage.height + 1

    val hidden: Float
        get() = content.height * scale - stage.height + 2 * margin

    val scrolled: Float
        get() = if (hidden <= 0f) 0f else (margin - value.y - content.top * scale) / hidden

    val portion: Float
        get() = stage.height / (content.height * scale + 2 * margin)

    // Typing keeps the picture at the size it has, and so does a person's own zoom. Only a picture
    // that was resting follows the space it is given.
    suspend fun show(content: Rect, stage: Size, margin: Float, typing: Boolean = false) {
        val first = this.stage == Size.Zero || this.content.isEmpty
        val moved = this.content != content || this.margin != margin
        val followed = !first && !moved && value == rest()
        val place = if (first) 0f else scrolled
        val middle = (this.stage.height / 2 - value.y) / scale
        this.content = content
        this.margin = margin
        this.stage = stage
        if (content.isEmpty || stage.minDimension <= 0f) return
        if (moved) zoomed = false
        when {
            first || followed && !typing -> view.snapTo(rest())
            typing || zoomed -> view.snapTo(clamped(value))
            else -> view.animateTo(kept(place, middle), CapMotion.smooth(THRESHOLD))
        }
    }

    // A long page opens as wide as the screen with its top in view. Shrunk to fit it would be a
    // ribbon nobody can read.
    private fun rest(): ShotView {
        val whole = whole()
        val wide = (stage.width - 2 * margin) / content.width
        val long = content.height > content.width * LONG
        val scale = if (long && whole < wide * RIBBON) wide else whole
        return clamped(
                ShotView(
                    (stage.width - content.width * scale) / 2 - content.left * scale,
                    max(margin, (stage.height - content.height * scale) / 2) - content.top * scale,
                    scale,
                )
            )
            // On whole pixels, so fine lines in the picture are as sharp as they can be.
            .let { it.copy(x = round(it.x), y = round(it.y)) }
    }

    // Cropping or framing a long page halfway down it stays halfway down it.
    private fun kept(place: Float, middle: Float): ShotView {
        val rest = rest()
        if (place <= AT_END || content.height * rest.scale <= stage.height) return rest
        val y =
            if (place >= 1 - AT_END) -Float.MAX_VALUE else stage.height / 2 - middle * rest.scale
        return clamped(rest.copy(y = y)).let { it.copy(y = round(it.y)) }
    }

    private fun whole(): Float =
        min(
            (stage.width - 2 * margin) / content.width,
            (stage.height - 2 * margin) / content.height,
        )

    private fun most(): Float = max(rest().scale * 8f, CLOSEST)

    private fun clamped(to: ShotView): ShotView {
        fun axis(at: Float, from: Float, size: Float, room: Float): Float {
            val start = from * to.scale
            val length = size * to.scale
            if (length <= room - 2 * margin) return (room - length) / 2 - start
            return at.coerceIn(room - margin - length - start, margin - start)
        }
        return ShotView(
            axis(to.x, content.left, content.width, stage.width),
            axis(to.y, content.top, content.height, stage.height),
            to.scale,
        )
    }

    suspend fun move(around: Offset, pan: Offset, zoom: Float) {
        val scale = (value.scale * zoom).coerceIn(whole() * 0.8f, most() * 1.2f)
        val change = scale / value.scale
        val next =
            ShotView(
                around.x + pan.x - (around.x - value.x) * change,
                around.y + pan.y - (around.y - value.y) * change,
                scale,
            )
        val kept = clamped(next)
        val before = clamped(value)
        view.snapTo(
            ShotView(
                kept.x + stretched(value.x - before.x, next.x - kept.x),
                kept.y + stretched(value.y - before.y, next.y - kept.y),
                scale,
            )
        )
    }

    private fun stretched(before: Float, after: Float): Float =
        if (abs(after) > abs(before)) before + (after - before) * PULL else after

    suspend fun settle(velocity: Offset) {
        val scale = value.scale.coerceIn(whole(), most())
        val middle = Offset(stage.width / 2, stage.height / 2)
        val change = scale / value.scale
        val thrown =
            clamped(
                ShotView(
                    middle.x - (middle.x - value.x) * change + velocity.x * GLIDE,
                    middle.y - (middle.y - value.y) * change + velocity.y * GLIDE,
                    scale,
                )
            )
        zoomed = abs(scale / rest().scale - 1) > 0.02f
        if (thrown == value) return
        view.animateTo(
            thrown,
            CapMotion.gentle(THRESHOLD),
            ShotView(velocity.x, velocity.y, 0f),
        )
    }

    suspend fun scrollTo(part: Float) {
        view.snapTo(
            clamped(value.copy(y = margin - part.coerceIn(0f, 1f) * hidden - content.top * scale))
        )
    }

    suspend fun reach(y: Double) {
        val middle = value.copy(y = stage.height / 2 - (y * scale).toFloat())
        view.animateTo(clamped(middle), CapMotion.smooth(THRESHOLD))
    }

    suspend fun reveal(box: Rect, margin: Float) {
        val top = value.y + box.top * scale
        val bottom = value.y + box.bottom * scale
        val by =
            if (bottom > stage.height - margin) stage.height - margin - bottom
            else if (top < margin) margin - top else return
        view.animateTo(value.copy(y = value.y + by), CapMotion.smooth(THRESHOLD))
    }

    suspend fun stop() = view.stop()

    private companion object {
        const val LONG = 3f
        const val RIBBON = 0.42f
        const val AT_END = 0.002f
        const val CLOSEST = 4f
        const val PULL = 0.35f
        const val GLIDE = 0.18f
        val THRESHOLD = ShotView(0.5f, 0.5f, 0.0005f)
        val CONVERTER =
            TwoWayConverter<ShotView, AnimationVector3D>(
                { AnimationVector3D(it.x, it.y, it.scale) },
                { ShotView(it.v1, it.v2, it.v3) },
            )
    }
}
