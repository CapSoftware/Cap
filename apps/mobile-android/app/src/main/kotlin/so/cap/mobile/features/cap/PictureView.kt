package so.cap.mobile.features.cap

import android.graphics.Path
import android.graphics.RectF
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.toRect
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.WindowInfo
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.util.fastForEach
import androidx.compose.ui.util.lerp
import coil3.compose.asPainter
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.collectLatest
import so.cap.kit.CapSummary
import so.cap.kit.PictureFrame
import so.cap.kit.SafeUrl
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader

/**
 * A screenshot on the page and full screen. The page moves it like a video. A long one also grows a
 * longer window on the way to full screen, so it is always as wide as it can be.
 */
internal class PictureView(
    private val viewer: ViewerState,
    private val poster: Poster,
    private val shape: () -> Float,
    private val screen: WindowInfo,
) {
    private val ratio: Float
        get() = shape()

    private val aspect: Float
        get() = poster.aspect ?: ratio

    private val window: IntSize
        get() = screen.containerSize

    var size by mutableStateOf(Size.Zero)
    var sharp by mutableStateOf<SharpPicture?>(null)
    var showsBar by mutableStateOf(true)

    val isPage: Boolean
        get() = PictureFrame.isPage(aspect)

    fun open() {
        showsBar = true
        viewer.isReading = true
    }

    /** The room the picture has in a stage of [width] by [height] once nothing moves. */
    fun frame(width: Float, height: Float): PictureFrame {
        if (viewer.isFull) return PictureFrame(width, height, aspect, isPage, viewer.openTop)
        val box = ViewerGeometry.fitted(ratio, width, height)
        return PictureFrame(box.width, box.height, aspect, isPage)
    }

    fun frameFor(full: Boolean): PictureFrame =
        if (full)
            PictureFrame(
                window.width.toFloat(),
                window.height.toFloat(),
                aspect,
                isPage,
                viewer.openTop,
            )
        else PictureFrame(viewer.openWidth, viewer.openWidth / ratio, aspect, isPage)

    fun canMove(frame: PictureFrame, down: Boolean): Boolean =
        viewer.zoom.isZoomed ||
            (isPage &&
                if (down) viewer.zoom.y < 0f else viewer.zoom.y > -frame.spare(viewer.zoom.scale))

    private fun box(): Rect =
        if (viewer.isFull) ViewerGeometry.fitted(ratio, size.width, size.height) else size.toRect()

    private fun whole(): Rect =
        ViewerGeometry.fitted(ratio, window.width.toFloat(), window.height.toFloat())

    private fun scale(box: Rect): Float =
        lerp(viewer.openWidth, whole().width, viewer.fullness) / box.width

    /** What can be seen of the picture. The page scales what is drawn here, so that is undone. */
    fun frameNow(): Rect {
        val box = box()
        val full = viewer.fullness
        if (full == 0f || box.width <= 0f) return box
        val whole = whole()
        val open = viewer.openWidth
        val scale = scale(box)
        val left = box.left - full * whole.left / scale
        val top = box.top - full * whole.top / scale
        return Rect(
            left,
            top,
            left + lerp(open, window.width.toFloat(), full) / scale,
            top + lerp(open / box.width * box.height, window.height.toFloat(), full) / scale,
        )
    }

    fun picture(frame: Rect): Rect {
        val zoom = viewer.zoom
        val factor = viewer.zoomFactor(frame.width)
        if (isPage) {
            val width = frame.width * zoom.scale
            val height = width / aspect
            val left = frame.center.x - width / 2f + zoom.x * factor
            // The thumbnail it grows out of shows the middle.
            val box = size.width / size.height
            val wide = if (viewer.isFull) 0f else ((box - ratio) / (WIDE - ratio)).coerceIn(0f, 1f)
            val inset = viewer.openTop * viewer.fullness / scale(box())
            val top = frame.top + inset + zoom.y * factor - (height - frame.height) / 2f * wide
            return Rect(left, top, left + width, top + height)
        }
        val box = box()
        val width = max(box.width, box.height * aspect) * zoom.scale
        val height = width / aspect
        val center = box.center + Offset(zoom.x * factor, zoom.y * factor)
        return Rect(
            center.x - width / 2f,
            center.y - height / 2f,
            center.x + width / 2f,
            center.y + height / 2f,
        )
    }

    fun wanted(picture: SharpPicture): Bands? {
        if (size.width <= 0f) return null
        val frame = frameNow()
        val place = picture(frame)
        return picture.bandsFor(
            place.width,
            (frame.top - place.top) / place.height,
            (frame.bottom - place.top) / place.height,
        )
    }

    private companion object {
        const val WIDE = 16f / 9f
    }
}

@Composable
internal fun rememberPictureView(
    viewer: ViewerState,
    poster: Poster,
    cap: CapSummary?,
    isScreenshot: Boolean,
    shape: () -> Float,
): PictureView? {
    if (!isScreenshot || poster.image == null || cap == null) return null
    val screen = LocalWindowInfo.current
    val view = remember(viewer, poster, screen) { PictureView(viewer, poster, shape, screen) }
    val context = LocalContext.current
    val loader = LocalImageLoader.current
    val url = SafeUrl.media(cap.thumbnailUrl, LocalCapEnvironment.current)
    val key by rememberUpdatedState(cap.pictureKey)
    LaunchedEffect(view, loader, url) {
        if (loader == null || url == null) return@LaunchedEffect
        val file = loader.original(context, url, key) ?: return@LaunchedEffect
        val sharp = SharpPicture.open(file) ?: return@LaunchedEffect
        try {
            view.sharp = sharp
            snapshotFlow { view.wanted(sharp) }.collectLatest { if (it != null) sharp.show(it) }
        } finally {
            view.sharp = null
            sharp.close()
        }
    }
    return view
}

@Composable
internal fun PictureCanvas(
    view: PictureView,
    poster: Poster,
    viewer: ViewerState,
    stageWidth: () -> Int,
    modifier: Modifier = Modifier,
) {
    val image = poster.image ?: return
    val context = LocalContext.current
    val painter = remember(image) { image.asPainter(context) }
    val outline = remember { Path() }
    val edge = remember { RectF() }
    Box(
        modifier
            .fillMaxSize()
            .onSizeChanged { view.size = it.toSize() }
            .drawBehind {
                val frame = view.frameNow()
                val place = view.picture(frame)
                // A picture with room beside it keeps the corners of its thumbnail.
                val beside = !viewer.isFull && size.width < stageWidth() - 1
                val corner =
                    max(
                        if (beside) STAGE_CORNER.toPx() * (1f - viewer.fullness) else 0f,
                        (28 * viewer.shrunk).dp.toPx(),
                    )
                edge.set(frame.left, frame.top, frame.right, frame.bottom)
                outline.rewind()
                outline.addRoundRect(edge, corner, corner, Path.Direction.CW)
                drawIntoCanvas {
                    val canvas = it.nativeCanvas
                    val saved = canvas.save()
                    canvas.clipPath(outline)
                    drawPicture(painter, view.sharp, place)
                    canvas.restoreToCount(saved)
                }
            }
    )
}

private fun DrawScope.drawPicture(painter: Painter, sharp: SharpPicture?, place: Rect) {
    translate(place.left, place.top) { with(painter) { draw(place.size) } }
    if (sharp == null) return
    val left = place.left.roundToInt()
    val width = place.right.roundToInt() - left
    sharp.bands.fastForEach { band ->
        val top = (place.top + sharp.topOf(band) * place.height).roundToInt()
        val bottom = (place.top + sharp.bottomOf(band) * place.height).roundToInt()
        drawImage(
            band.image,
            dstOffset = IntOffset(left, top),
            dstSize = IntSize(width, bottom - top),
        )
    }
}
