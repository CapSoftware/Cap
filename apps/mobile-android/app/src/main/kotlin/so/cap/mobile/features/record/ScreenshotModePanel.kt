package so.cap.mobile.features.record

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem

/** Android needs a moment to get Cap out of the way, so a screenshot never fires at once. */
internal const val SHORTEST_SCREENSHOT_DELAY = 3

/** What Screenshot mode shows under the dial. There is room for three. */
@Composable
internal fun screenshotChoices(
    wholePage: Boolean,
    onWholePage: (Boolean) -> Unit,
    onImport: () -> Unit,
): RecorderChoices {
    var choosing by remember { mutableStateOf(false) }
    val extent =
        stringResource(
            if (wholePage) R.string.long_screenshot_whole_page
            else R.string.long_screenshot_one_screen
        )
    return RecorderChoices(
        "screenshot",
        listOf(
            RecorderChoice(
                "extent",
                extent,
                if (wholePage) CapIcons.LongScreenshot else CapIcons.Phone,
                opens = true,
                description = stringResource(R.string.long_screenshot_extent),
                state = extent,
                tag = "screenshot-extent",
                menu = {
                    CapMenu(choosing, onDismiss = { choosing = false }) {
                        for (whole in listOf(false, true)) {
                            CapMenuItem(
                                stringResource(
                                    if (whole) R.string.long_screenshot_whole_page
                                    else R.string.long_screenshot_one_screen
                                ),
                                onClick = {
                                    choosing = false
                                    onWholePage(whole)
                                },
                                modifier =
                                    Modifier.testTag(if (whole) "extent-page" else "extent-screen"),
                                icon = if (whole) CapIcons.LongScreenshot else CapIcons.Phone,
                                detail =
                                    if (whole) stringResource(R.string.long_screenshot_caption)
                                    else null,
                                selected = whole == wholePage,
                            )
                        }
                    }
                },
                onClick = { choosing = true },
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
}
