package so.cap.mobile

import android.content.Intent
import androidx.activity.compose.setContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performTouchInput
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.Rgb
import so.cap.kit.ScreenshotProject
import so.cap.mobile.features.screenshot.ScreenshotEditorModel
import so.cap.mobile.features.screenshot.ScreenshotEditorScreen
import so.cap.mobile.features.screenshot.ScreenshotImages

@RunWith(AndroidJUnit4::class)
class ScreenshotEditorTest {
    @get:Rule val compose = createEmptyComposeRule()

    @Test
    fun aCropFollowsTheFingerUntilItLifts() {
        val model =
            ScreenshotEditorModel(
                ScreenshotProject(
                    "crop",
                    1000,
                    1000,
                    background =
                        BackgroundConfiguration(
                            source = BackgroundSource.Color(Rgb(0x00, 0x00, 0x00)),
                            padding = 0.0,
                            rounding = 0.0,
                            shadow = 0.0,
                        ),
                ),
                {},
                { 0.0 to 0.0 },
            )
        model.choose(ScreenshotEditorModel.Tool.CROP)
        val images = ScreenshotImages.of(createBitmap(1000, 1000))
        val intent =
            Intent(ApplicationProvider.getApplicationContext(), GalleryActivity::class.java)
        ActivityScenario.launch<GalleryActivity>(intent).use { scenario ->
            scenario.onActivity {
                it.setContent { ScreenshotEditorScreen(model, images, onClose = {}, onDone = {}) }
            }
            val canvas = compose.onNode(hasTestTag("screenshot-canvas"))

            canvas.performTouchInput {
                down(Offset(width * 0.1f, height * 0.1f))
                moveTo(Offset(width * 0.15f, height * 0.1f))
                moveTo(Offset(width * 0.5f, height * 0.3f))
            }
            canvas.performTouchInput {
                moveTo(Offset(width * 0.9f, height * 0.9f))
                up()
            }

            val crop = checkNotNull(compose.runOnIdle { model.project.crop })
            assertEquals(800.0, crop.height, CROP_TOLERANCE)
            assertTrue("the crop is ${crop.width} wide", crop.width > 700.0)
        }
    }

    private companion object {
        const val CROP_TOLERANCE = 30.0
    }
}
