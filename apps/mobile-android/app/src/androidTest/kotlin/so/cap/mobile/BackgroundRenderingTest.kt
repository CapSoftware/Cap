package so.cap.mobile

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.core.graphics.createBitmap
import androidx.core.graphics.set
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import kotlin.math.abs
import kotlin.math.roundToInt
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundSource
import so.cap.kit.DeviceStyle
import so.cap.kit.ScreenshotLooks
import so.cap.kit.ScreenshotProject
import so.cap.kit.Studio
import so.cap.kit.StudioTrack
import so.cap.mobile.features.screenshot.ScreenshotImages
import so.cap.mobile.features.screenshot.renderScreenshot
import so.cap.mobile.features.studio.SkyClouds
import so.cap.mobile.features.studio.Wallpaper
import so.cap.mobile.features.studio.drawBackground

@RunWith(AndroidJUnit4::class)
class BackgroundRenderingTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()

    @Test
    fun skyUsesTheExactDesignStopsAndItsCloudLayoutDependsOnTheEditor() {
        val studio = render(Studio.SKY_WALLPAPER, SkyClouds.STUDIO)
        val screenshot = render(Studio.SKY_WALLPAPER, SkyClouds.SCREENSHOT)

        assertClose(0xFF0090FF.toInt(), studio.pixel(0.5, 0.0))
        assertClose(0xFF2EB4FF.toInt(), studio.pixel(0.5, 0.48), tolerance = 5)
        assertClose(0xFFC5EAFF.toInt(), studio.pixel(0.5, 1.0))

        val upperStudio = horizontalReds(studio, 0.72..1.0, 0.18)
        val upperScreenshot = horizontalReds(screenshot, 0.72..1.0, 0.18)
        assertTrue(upperStudio.max() - upperStudio.min() > 50)
        assertTrue(upperStudio.toSet().size > 4)
        assertTrue(upperScreenshot.max() - upperScreenshot.min() <= 2)
        assertTrue(reds(studio, 0.0..0.28, 0.68..0.9).max() > 225)
        assertTrue(reds(screenshot, 0.0..0.28, 0.68..0.9).max() > 225)
    }

    @Test
    fun theOtherDesignWallpapersUseTheExactDesignColours() {
        assertClose(
            0xFF2E3A6E.toInt(),
            render(Studio.DUSK_WALLPAPER).pixel(0.5, 0.0),
            tolerance = 2,
        )
        assertClose(
            0xFFF2A07B.toInt(),
            render(Studio.DUSK_WALLPAPER).pixel(0.5, 1.0),
            tolerance = 2,
        )
        assertClose(0xFFF0EEE8.toInt(), render(Studio.PAPER_WALLPAPER).pixel(0.5, 0.5))
        assertClose(0xFF1B1B1B.toInt(), render(Studio.INK_WALLPAPER).pixel(0.5, 0.5))
        assertClose(0xFFBFE8D5.toInt(), render(Studio.MINT_WALLPAPER).pixel(0.5, 0.5))
        assertClose(0xFFE7D9C4.toInt(), render(Studio.SAND_WALLPAPER).pixel(0.5, 0.5))
    }

    @Test
    fun aScreenshotOnTheSkyHasOneCloud() {
        val app = ApplicationProvider.getApplicationContext<CapApplication>()
        val source = createBitmap(1080, 2400)
        for (y in 0 until source.height) for (x in 0 until source.width step 4) {
            val value = if ((x + y) / 40 % 2 == 0) 0xFFFFFFFF.toInt() else 0xFF202020.toInt()
            for (dx in 0 until 4) source[x + dx, y] = value
        }
        val project =
            ScreenshotProject(
                "sky",
                source.width,
                source.height,
                background =
                    ScreenshotLooks.balanced(
                        Studio.SKY_WALLPAPER,
                        StudioTrack(source.width, source.height),
                        DeviceStyle(),
                    ),
            )

        val rendered = renderScreenshot(app, project, ScreenshotImages.of(source))
        File(app.cacheDir, "default-screenshot.png").outputStream().use {
            rendered.compress(Bitmap.CompressFormat.PNG, 100, it)
        }

        assertClose(0xFF0090FF.toInt(), rendered.getPixel(rendered.width / 2, 0), tolerance = 3)
        assertClose(
            0xFFC5EAFF.toInt(),
            rendered.getPixel(rendered.width / 2, rendered.height - 1),
            tolerance = 3,
        )
        val upper = horizontalReds(rendered, 0.95..1.0, 0.18)
        assertTrue(upper.max() - upper.min() <= 2)
        assertTrue(reds(rendered, 0.0..0.28, 0.68..0.9).max() > 225)
    }

    @Test
    fun aLegacyWallpaperStillDecodesAndRenders() {
        val app = ApplicationProvider.getApplicationContext<CapApplication>()
        val legacy = Wallpaper.of("blue/1")
        assertNotNull(legacy)
        val bitmap = BitmapFactory.decodeResource(app.resources, legacy!!.image).asImageBitmap()
        val rendered = render(BackgroundSource.Wallpaper("blue/1"), bitmap = bitmap)
        val colours = mutableSetOf<Int>()
        for (y in 0 until rendered.height step 24) for (x in 0 until rendered.width step 24) {
            colours += rendered.getPixel(x, y)
        }
        assertTrue(colours.size > 4)
    }

    private fun render(
        source: BackgroundSource,
        clouds: SkyClouds = SkyClouds.NONE,
        bitmap: androidx.compose.ui.graphics.ImageBitmap? = null,
    ): Bitmap {
        val image = androidx.compose.ui.graphics.ImageBitmap(DESIGN_WIDTH, DESIGN_HEIGHT)
        CanvasDrawScope().draw(
            Density(1f),
            LayoutDirection.Ltr,
            Canvas(image),
            Size(DESIGN_WIDTH.toFloat(), DESIGN_HEIGHT.toFloat()),
        ) {
            drawBackground(source, bitmap, clouds)
        }
        return image.asAndroidBitmap()
    }

    private fun Bitmap.pixel(x: Double, y: Double): Int =
        getPixel(
            (x * (width - 1)).roundToInt().coerceIn(0, width - 1),
            (y * (height - 1)).roundToInt().coerceIn(0, height - 1),
        )

    private fun horizontalReds(
        bitmap: Bitmap,
        xs: ClosedFloatingPointRange<Double>,
        yFraction: Double,
    ): List<Int> {
        val left = (xs.start * bitmap.width).roundToInt().coerceIn(0, bitmap.width - 1)
        val right = (xs.endInclusive * bitmap.width).roundToInt().coerceIn(left, bitmap.width - 1)
        val y = (yFraction * bitmap.height).roundToInt().coerceIn(0, bitmap.height - 1)
        return (left..right).map { x -> android.graphics.Color.red(bitmap.getPixel(x, y)) }
    }

    private fun reds(
        bitmap: Bitmap,
        xs: ClosedFloatingPointRange<Double>,
        ys: ClosedFloatingPointRange<Double>,
    ): List<Int> {
        val left = (xs.start * bitmap.width).roundToInt().coerceIn(0, bitmap.width - 1)
        val right = (xs.endInclusive * bitmap.width).roundToInt().coerceIn(left, bitmap.width - 1)
        val top = (ys.start * bitmap.height).roundToInt().coerceIn(0, bitmap.height - 1)
        val bottom = (ys.endInclusive * bitmap.height).roundToInt().coerceIn(top, bitmap.height - 1)
        val values = mutableListOf<Int>()
        for (y in top..bottom) for (x in left..right) {
            values += android.graphics.Color.red(bitmap.getPixel(x, y))
        }
        return values
    }

    private fun assertClose(expected: Int, actual: Int, tolerance: Int = 1) {
        for (shift in intArrayOf(24, 16, 8, 0)) {
            assertTrue(
                abs(((expected shr shift) and 0xFF) - ((actual shr shift) and 0xFF)) <= tolerance
            )
        }
    }

    private companion object {
        const val DESIGN_WIDTH = 194
        const val DESIGN_HEIGHT = 344
    }
}
