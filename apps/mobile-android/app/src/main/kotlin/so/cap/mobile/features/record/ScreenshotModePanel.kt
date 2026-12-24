package so.cap.mobile.features.record

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.withContext
import so.cap.mobile.R
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.designsystem.CapIcons

/** Android needs a moment to get Cap out of the way, so a screenshot never fires at once. */
internal const val SHORTEST_SCREENSHOT_DELAY = 3

/** What Screenshot mode shows under the dial. There is room for three. */
@Composable
internal fun screenshotChoices(
    wholePage: Boolean,
    onWholePage: (Boolean) -> Unit,
    onImport: () -> Unit,
): RecorderChoices =
    RecorderChoices(
        "screenshot",
        listOf(
            RecorderChoice(
                "whole-page",
                stringResource(R.string.long_screenshot_whole_page),
                CapIcons.LongScreenshot,
                on = wholePage,
                onClick = { onWholePage(!wholePage) },
            ),
            RecorderChoice(
                "import",
                stringResource(R.string.screenshot_import_short),
                CapIcons.ImageAdd,
                description = stringResource(R.string.screenshot_import),
                onClick = onImport,
            ),
        ),
    )

internal class LastScreenshot(val id: String, val picture: Bitmap?)

/** The newest screenshot on this phone, as it was left. */
@Composable
internal fun rememberLastScreenshot(projects: ScreenshotProjects): LastScreenshot? {
    val height = with(LocalDensity.current) { 32.dp.roundToPx() }
    val last by
        produceState<LastScreenshot?>(null, projects, height) {
            projects.changes.collectLatest {
                value =
                    withContext(Dispatchers.IO) {
                        projects.all().firstOrNull()?.let {
                            LastScreenshot(it.id, beginning(it.picture, height))
                        }
                    }
            }
        }
    return last
}

private fun beginning(file: File, height: Int): Bitmap? =
    try {
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
            val shrunk = maxOf(1, info.size.width / (height * 2))
            decoder.setTargetSampleSize(shrunk)
        }
    } catch (_: IOException) {
        null
    }
