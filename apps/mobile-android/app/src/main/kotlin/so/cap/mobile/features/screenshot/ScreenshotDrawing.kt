package so.cap.mobile.features.screenshot

import android.content.Context
import android.graphics.Bitmap
import android.graphics.RectF
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.drawscope.inset
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.core.graphics.createBitmap
import java.lang.ref.SoftReference
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.max
import kotlin.math.min
import so.cap.kit.Annotation
import so.cap.kit.AnnotationType
import so.cap.kit.BackgroundSource
import so.cap.kit.MaskType
import so.cap.kit.ScreenshotProject
import so.cap.kit.ScreenshotRect
import so.cap.kit.StatusBarLayout
import so.cap.kit.StatusBars
import so.cap.kit.StudioLayout
import so.cap.kit.layer
import so.cap.kit.solid
import so.cap.mobile.features.studio.SkyClouds
import so.cap.mobile.features.studio.Wallpaper
import so.cap.mobile.features.studio.drawBackground
import so.cap.mobile.features.studio.drawDeviceBody
import so.cap.mobile.features.studio.drawPunchHole
import so.cap.mobile.features.studio.drawStatusBar
import so.cap.mobile.features.studio.exportTextMeasurer
import so.cap.mobile.features.studio.toRect

typealias PictureSource = (top: Double, bottom: Double) -> List<PlacedSlice>

class PlacedSlice(val bitmap: Bitmap, val top: Int, val rows: Int)

fun ScreenshotImages.source(): PictureSource = { top, bottom ->
    slices(top, bottom).map { PlacedSlice(picture(it), it.top, it.rows) }
}

fun ScreenshotProject.wallpaper(context: Context): ImageBitmap? =
    (background.source as? BackgroundSource.Wallpaper)
        ?.let { Wallpaper.of(it.id) }
        ?.let { found ->
            Wallpapers.getOrPut(found.image) {
                    SoftReference(ImageBitmap.imageResource(context.resources, found.image))
                }
                .get() ?: ImageBitmap.imageResource(context.resources, found.image)
        }

// Looks are drawn and swapped as fast as they are tapped, so their pictures are read once.
private val Wallpapers = ConcurrentHashMap<Int, SoftReference<ImageBitmap>>()

// The screen and the file are drawn by this one class in file pixels. The screen only adds a
// position and a scale in front.
class ScreenshotScene(
    val project: ScreenshotProject,
    val images: ScreenshotImages,
    val wallpaper: ImageBitmap?,
    private val text: TextMeasurer,
    val geometry: ScreenshotGeometry = ScreenshotGeometry.exact(project),
    private val picture: PictureSource = images.source(),
    private val whole: PictureSource = picture,
) {
    private val marks = MarkPainter(text, project, images)
    private val display = geometry.display
    private val card =
        Path().apply {
            addRoundRect(RoundRect(display.toRect(), CornerRadius(geometry.radius.toFloat())))
        }
    private val square = geometry.radius == 0.0
    private val style = project.background.device
    private val cleanBar: StatusBarLayout? =
        project.statusBar?.takeIf { style.cleanStatusBar }?.let(StatusBars::layout)

    val size = Size(geometry.output.width.toFloat(), geometry.output.height.toFloat())

    // The whole file measured from the picture's own corner.
    val content =
        Rect(
            Offset(
                (geometry.visible.x - display.x).toFloat(),
                (geometry.visible.y - display.y).toFloat(),
            ),
            size,
        )

    fun DrawScope.drawAll(seen: Rect) {
        drawBase(seen)
        onCard { for (piece in pieces(project.annotations)) piece.run { draw() } }
        drawHole()
    }

    /** The picture in its frame, with nothing on it. */
    fun DrawScope.drawBase(seen: Rect) {
        drawBackdrop()
        onCard { drawPicture(seen) }
    }

    /** What [drawBase] would take from the picture, to tell whether it has to be drawn again. */
    fun parts(seen: Rect): List<Bitmap> = parts(whole, rows(seen))

    private fun parts(from: PictureSource, rows: ClosedRange<Double>): List<Bitmap> =
        from(rows.start, rows.endInclusive).map { it.bitmap }

    /** Everything on the picture from the lowest to the highest. */
    fun pieces(marks: List<Annotation>): List<Piece> {
        val order = marks.sortedBy { it.type.layer }
        val covers = order.filter { it.type == AnnotationType.MASK }
        val lights = order.filter { it.type == AnnotationType.SPOTLIGHT }
        val around = listOf(geometry.visible, cleanBar, project.barColor)
        var steps = 0
        return order.mapNotNull { mark ->
            when (mark.type) {
                AnnotationType.MASK ->
                    Piece(mark, listOf(mark, around), { reach(mark) }) { drawMask(mark) }
                AnnotationType.SPOTLIGHT ->
                    if (mark !== lights.first()) null
                    else
                        Piece(lights, listOf(lights, around), { geometry.visible.toRect() }) {
                            drawSpotlights(lights)
                        }
                AnnotationType.MAGNIFIER -> {
                    val seen = parts(picture, magnified(mark))
                    Piece(mark, listOf(mark, covers, around, seen), { reach(mark) }) {
                        drawMagnifier(mark, covers)
                    }
                }
                AnnotationType.STEP -> {
                    val number = ++steps
                    Piece(mark, listOf(mark, number), { reach(mark) }) { drawMark(mark, number) }
                }
                else -> Piece(mark, mark, { reach(mark) }) { drawMark(mark, 0) }
            }
        }
    }

    private fun reach(mark: Annotation): Rect = this.marks.reach(mark)

    private fun DrawScope.drawMark(mark: Annotation, step: Int) =
        with(this@ScreenshotScene.marks) { draw(mark, step) }

    fun DrawScope.drawHole() {
        if (geometry.device == null || !style.punchHole) return
        val hole = geometry.punchHole(project) ?: return
        clipPath(card) { drawPunchHole(hole) }
    }

    fun DrawScope.onCard(block: DrawScope.() -> Unit) = clipped(ClipOp.Intersect, block)

    /** What hangs over the picture's edge and won't be in the file. */
    fun DrawScope.offCard(block: DrawScope.() -> Unit) = clipped(ClipOp.Difference, block)

    private fun DrawScope.clipped(op: ClipOp, block: DrawScope.() -> Unit) {
        val inner: DrawScope.() -> Unit = {
            translate(
                (display.x - geometry.visible.x).toFloat(),
                (display.y - geometry.visible.y).toFloat(),
            ) {
                scale(geometry.scale.toFloat(), Offset.Zero) { block() }
            }
        }
        if (square) {
            clipRect(
                display.x.toFloat(),
                display.y.toFloat(),
                display.right.toFloat(),
                display.bottom.toFloat(),
                op,
            ) {
                inner()
            }
        } else clipPath(card, op) { inner() }
    }

    private fun DrawScope.drawBackdrop() {
        val source = project.background.source
        if (source != BackgroundSource.None) {
            val whole = this@ScreenshotScene.size
            val fit = min(1f, BACKDROP_EDGE / whole.maxDimension)
            scale(1 / fit, Offset.Zero) {
                inset(0f, 0f, size.width - whole.width * fit, size.height - whole.height * fit) {
                    drawBackground(source, wallpaper, SkyClouds.SCREENSHOT)
                }
            }
        }
        val device = geometry.device
        val body = device?.body ?: display
        val radius = (device?.bodyRadius ?: geometry.radius).toFloat()
        val shadow = StudioLayout.shadow(project.background, body)
        if (shadow.opacity > 0) {
            drawIntoCanvas { canvas ->
                val paint =
                    android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
                        color = android.graphics.Color.BLACK
                        setShadowLayer(
                            max(1f, shadow.blur.toFloat()),
                            0f,
                            shadow.offsetY.toFloat(),
                            Color.Black.copy(alpha = shadow.opacity.toFloat()).toArgb(),
                        )
                    }
                canvas.nativeCanvas.drawRoundRect(
                    body.x.toFloat(),
                    body.y.toFloat(),
                    body.right.toFloat(),
                    body.bottom.toFloat(),
                    radius,
                    radius,
                    paint,
                )
            }
        }
        if (device != null) drawDeviceBody(device, style.finish)
    }

    private fun DrawScope.drawPicture(seen: Rect) {
        drawSlices(whole, rows(seen))
        drawCleanBar()
    }

    private fun rows(seen: Rect): ClosedRange<Double> {
        val visible = geometry.visible
        val shift = visible.y - display.y / geometry.scale
        val top = max(visible.y, seen.top / geometry.scale + shift)
        return top..min(visible.bottom, seen.bottom / geometry.scale + shift)
    }

    private fun DrawScope.drawSlices(source: PictureSource, rows: ClosedRange<Double>) {
        drawIntoCanvas { canvas ->
            for (slice in source(rows.start, rows.endInclusive)) {
                canvas.nativeCanvas.drawBitmap(
                    slice.bitmap,
                    null,
                    RectF(
                        0f,
                        slice.top.toFloat(),
                        images.width.toFloat(),
                        (slice.top + slice.rows).toFloat(),
                    ),
                    SMOOTH,
                )
            }
        }
    }

    private fun DrawScope.drawCleanBar() {
        cleanBar?.let { drawStatusBar(it, project.barColor, text) }
    }

    private fun DrawScope.drawMask(mark: Annotation) {
        val pixelated = mark.maskType == MaskType.PIXELATE
        val cover = images.cover(if (pixelated) MaskType.PIXELATE else MaskType.BLUR)
        val box = mark.bounds
        val radius = min(project.unit * COVER_RADIUS, min(box.width, box.height) / 2).toFloat()
        clipPath(rounded(box, radius)) {
            drawIntoCanvas {
                it.nativeCanvas.drawBitmap(
                    cover.bitmap,
                    null,
                    RectF(
                        0f,
                        0f,
                        (cover.bitmap.width * cover.scale).toFloat(),
                        (cover.bitmap.height * cover.scale).toFloat(),
                    ),
                    if (pixelated) CRISP else SMOOTH,
                )
            }
        }
        val bar = project.statusBar?.bar ?: return
        if (box.y < bar.bottom && box.bottom > bar.y) drawCleanBar()
    }

    private fun DrawScope.drawSpotlights(spotlights: List<Annotation>) {
        fun DrawScope.dim(rest: List<Annotation>) {
            val next = rest.firstOrNull()
            if (next == null) {
                val visible = geometry.visible
                drawRect(
                    SCRIM,
                    Offset(visible.x.toFloat(), visible.y.toFloat()),
                    Size(visible.width.toFloat(), visible.height.toFloat()),
                )
                return
            }
            val box = next.bounds
            val radius = min(project.unit * LIGHT_RADIUS, min(box.width, box.height) / 2).toFloat()
            clipPath(rounded(box, radius), ClipOp.Difference) { dim(rest.drop(1)) }
        }
        dim(spotlights)
    }

    private fun rounded(box: ScreenshotRect, radius: Float): Path =
        Path().apply { addRoundRect(RoundRect(box.toRect(), CornerRadius(radius))) }

    private fun magnified(mark: Annotation): ClosedRange<Double> {
        val box = mark.bounds
        val reach = min(box.width, box.height) / 2 / mark.zoom
        return box.centre.y - reach - 1..box.centre.y + reach + 1
    }

    private fun DrawScope.drawMagnifier(mark: Annotation, covers: List<Annotation>) {
        val box = mark.bounds
        val centre = Offset(box.centre.x.toFloat(), box.centre.y.toFloat())
        val radius = min(box.width, box.height).toFloat() / 2
        val zoom = mark.zoom.toFloat()
        val glass = Path().apply { addOval(box.toRect()) }
        with(marks) { drawLensShade(centre, radius) }
        clipPath(glass) {
            scale(zoom, centre) {
                val visible = geometry.visible
                clipRect(
                    visible.x.toFloat(),
                    visible.y.toFloat(),
                    visible.right.toFloat(),
                    visible.bottom.toFloat(),
                ) {
                    drawSlices(picture, magnified(mark))
                    drawCleanBar()
                    for (cover in covers) drawMask(cover)
                }
            }
        }
        with(marks) { drawLensRing(centre, radius) }
    }

    companion object {
        private const val BACKDROP_EDGE = 2048f
        private const val COVER_RADIUS = 3.0
        private const val LIGHT_RADIUS = 6.0
        private val SCRIM = Color.Black.copy(alpha = 0.58f)
        private val SMOOTH =
            android.graphics.Paint(android.graphics.Paint.FILTER_BITMAP_FLAG).apply {
                isAntiAlias = false
            }
        private val CRISP =
            android.graphics.Paint().apply {
                isAntiAlias = false
                isFilterBitmap = false
            }
    }
}

/** One thing on the picture. It has to be drawn again only when [made] is no longer equal. */
class Piece(
    val marks: List<Annotation>,
    val made: Any,
    val reach: () -> Rect,
    val draw: DrawScope.() -> Unit,
) {
    constructor(
        mark: Annotation,
        made: Any,
        reach: () -> Rect,
        draw: DrawScope.() -> Unit,
    ) : this(listOf(mark), made, reach, draw)

    val id = marks.first().id

    /** Solid marks lie on top. The rest are mixed into the picture below them. */
    val solid = marks.first().type.solid

    fun holds(id: String) = marks.any { it.id == id }
}

fun ScreenshotRect.toRect(): Rect =
    Rect(x.toFloat(), y.toFloat(), right.toFloat(), bottom.toFloat())

fun Canvas.drawScreenshot(size: Size, block: DrawScope.() -> Unit) =
    CanvasDrawScope().draw(Density(1f), LayoutDirection.Ltr, this, size, block)

fun renderScreenshot(
    context: Context,
    project: ScreenshotProject,
    images: ScreenshotImages,
): Bitmap {
    val scene =
        ScreenshotScene(project, images, project.wallpaper(context), exportTextMeasurer(context))
    val bitmap = createBitmap(scene.size.width.toInt(), scene.size.height.toInt())
    Canvas(bitmap.asImageBitmap()).drawScreenshot(scene.size) {
        with(scene) { drawAll(Rect(Offset.Zero, scene.size)) }
    }
    return bitmap
}

/** How a screenshot was left, small. A long page is shown by its beginning. */
fun screenshotCover(
    context: Context,
    project: ScreenshotProject,
    images: ScreenshotImages,
): Bitmap {
    val scene =
        ScreenshotScene(project, images, project.wallpaper(context), exportTextMeasurer(context))
    val width = min(COVER_WIDTH, scene.size.width)
    val scale = width / scene.size.width
    val height = min(scene.size.height * scale, width * COVER_LENGTH)
    val bitmap = createBitmap(max(1, width.toInt()), max(1, height.toInt()))
    bitmap.eraseColor(android.graphics.Color.WHITE)
    val canvas = Canvas(bitmap.asImageBitmap())
    canvas.scale(scale, scale)
    canvas.drawScreenshot(scene.size) {
        with(scene) { drawAll(Rect(Offset.Zero, Size(scene.size.width, height / scale))) }
    }
    return bitmap
}

private const val COVER_WIDTH = 540f
private const val COVER_LENGTH = 3
