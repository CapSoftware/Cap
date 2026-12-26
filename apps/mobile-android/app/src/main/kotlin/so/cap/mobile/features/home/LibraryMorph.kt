package so.cap.mobile.features.home

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.lazy.grid.LazyGridItemInfo
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.util.lerp
import kotlin.math.roundToInt
import kotlinx.coroutines.CompletableDeferred
import so.cap.mobile.app.LibraryLayout
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme

/**
 * Turns the list into the grid and back. Every picture is drawn on top of the words, in the order
 * of the list, and travels whole from its old place to its new one. The words of the old layout are
 * a photograph that fades away underneath.
 */
@Stable
internal class LibraryMorph(private val grid: LazyGridState) {
    var layout by mutableStateOf(LibraryLayout.GRID)
    var listPictureWidth = 0f
    var margin = 0f
    private var isRunning by mutableStateOf(false)
    private var takesPicture by mutableStateOf<CompletableDeferred<Unit>?>(null)
    private val progress = Animatable(1f)
    private var before: Before? = null
    private val pictures = mutableMapOf<String, GraphicsLayer>()

    val isAtRest: Boolean
        get() = !isRunning

    fun pictureOf(item: LazyGridItemInfo): Rect {
        val width =
            if (layout == LibraryLayout.LIST) listPictureWidth else item.size.width.toFloat()
        val top = grid.layoutInfo.beforeContentPadding + item.offset.y.toFloat()
        val inset = if (layout == LibraryLayout.LIST) (item.size.height - width / RATIO) / 2 else 0f
        return Rect(Offset(margin + item.offset.x, top + inset), Size(width, width / RATIO))
    }

    private val caps: List<LazyGridItemInfo>
        get() = grid.layoutInfo.visibleItemsInfo.filter { it.isCap }

    /** [screen] is where the grid has been drawing itself. */
    suspend fun fly(screen: GraphicsLayer, change: () -> Unit) {
        val drawn = CompletableDeferred<Unit>()
        takesPicture = drawn
        drawn.await()
        takesPicture = null
        val shot = screen.toImageBitmap()
        before =
            Before(
                shot,
                places = places().mapKeys { it.key as String },
                top =
                    grid.layoutInfo.visibleItemsInfo
                        .firstOrNull { it.isCap || it.isPeriod }
                        ?.let { grid.layoutInfo.beforeContentPadding + it.offset.y.toFloat() }
                        ?: 0f,
            )
        isRunning = true
        try {
            progress.snapTo(0f)
            change()
            progress.animateTo(1f, CapMotion.smooth())
        } finally {
            if (progress.value == 1f) {
                isRunning = false
                before = null
            }
        }
    }

    /** Where each picture is right now, on its way or not. */
    private fun places(): Map<Any, Rect> {
        val was = before
        val caps = caps
        if (!isRunning || was == null) return caps.associate { it.key to pictureOf(it) }
        val shift = was.shift(caps)
        return caps.associate { item ->
            val now = pictureOf(item)
            item.key to lerp(was.places[item.key] ?: now.translate(0f, -shift), now, progress.value)
        }
    }

    fun draw(scope: ContentDrawScope, screen: GraphicsLayer) {
        val drawn = takesPicture
        if (drawn == null) {
            scope.drawEverything()
            return
        }
        with(scope) { screen.record { this@with.drawEverything() } }
        scope.drawLayer(screen)
        drawn.complete(Unit)
    }

    private fun ContentDrawScope.drawEverything() {
        val was = before
        if (!isRunning || was == null) {
            drawContent()
            return
        }
        val at = progress.value
        val shift = was.shift(caps)
        val now = places()
        clipRect {
            was.drawWords(this, alpha = 1f - at / WORDS_GONE)
            this@drawEverything.drawContent()
            was.drawLeaving(this, now.keys, shift * at, alpha = (1f - at) / LEAVES_FROM)
            for ((key, place) in now) {
                val picture = pictures[key] ?: continue
                if (picture.size.width == 0) continue
                withTransform({
                    translate(place.left, place.top)
                    val scale = place.width / picture.size.width
                    scale(scale, scale, Offset.Zero)
                }) {
                    drawLayer(picture)
                }
            }
        }
    }

    /** How far the rows that come or go are pushed by those that stay. */
    private fun Before.shift(caps: List<LazyGridItemInfo>): Float {
        val last = caps.lastOrNull { it.key in places } ?: return 0f
        return pictureOf(last).bottom - places.getValue(last.key as String).bottom
    }

    val wordsAlpha: Float
        get() = if (isRunning) ((progress.value - WORDS_FROM) / WORDS_TAKE).coerceIn(0f, 1f) else 1f

    /** As wide as the picture is by now, so its corners and its label keep their own size. */
    fun widthOf(key: String, final: Int): Int {
        val old = before?.places?.get(key)?.width ?: return final
        return lerp(old, final.toFloat(), progress.value).roundToInt()
    }

    fun show(key: String, picture: GraphicsLayer) {
        pictures[key] = picture
    }

    fun hide(key: String, picture: GraphicsLayer) {
        pictures.remove(key, picture)
    }

    private class Before(
        private val shot: ImageBitmap,
        val places: Map<String, Rect>,
        private val top: Float,
    ) {
        private val holes = Path().apply { places.values.forEach(::addRect) }

        fun drawWords(scope: DrawScope, alpha: Float) {
            if (alpha <= 0f) return
            scope.clipRect(top = top) {
                clipPath(holes, ClipOp.Difference) { drawImage(shot, alpha = alpha) }
            }
        }

        fun drawLeaving(scope: DrawScope, staying: Set<Any>, shift: Float, alpha: Float) {
            for ((key, place) in places) {
                if (key in staying) continue
                val corner = CornerRadius(with(scope) { CapTheme.thumbnailRadius.toPx() })
                val shape = Path().apply { addRoundRect(RoundRect(place, corner)) }
                scope.translate(top = shift) {
                    clipPath(shape) { drawImage(shot, alpha = alpha.coerceIn(0f, 1f)) }
                }
            }
        }
    }

    private companion object {
        const val RATIO = 16f / 9f
        const val WORDS_GONE = 0.3f
        const val WORDS_FROM = 0.35f
        const val WORDS_TAKE = 0.45f
        const val LEAVES_FROM = 0.5f

        val LazyGridItemInfo.isCap
            get() = (key as? String)?.startsWith("cap:") == true

        val LazyGridItemInfo.isPeriod
            get() = (key as? String)?.startsWith("period:") == true
    }
}

/** The grid itself, which draws the pictures while they fly. */
@Composable
internal fun Modifier.drawsMorph(morph: LibraryMorph, screen: GraphicsLayer): Modifier =
    drawWithContent {
        morph.draw(this, screen)
    }

/** A picture that the grid draws on its way, instead of in its place. */
@Composable
internal fun Modifier.fliesWith(morph: LibraryMorph, key: String): Modifier {
    if (morph.isAtRest) return this
    val picture = rememberGraphicsLayer()
    DisposableEffect(morph, key, picture) {
        morph.show(key, picture)
        onDispose { morph.hide(key, picture) }
    }
    return layout { measurable, constraints ->
        val width = morph.widthOf(key, constraints.maxWidth)
        val height = (width * constraints.maxHeight.toFloat() / constraints.maxWidth).roundToInt()
        val placeable = measurable.measure(Constraints.fixed(width, height))
        layout(constraints.maxWidth, constraints.maxHeight) { placeable.place(0, 0) }
    }
        .drawWithContent { picture.record { this@drawWithContent.drawContent() } }
}

internal fun Modifier.fadesWith(morph: LibraryMorph): Modifier = graphicsLayer {
    alpha = morph.wordsAlpha
}
