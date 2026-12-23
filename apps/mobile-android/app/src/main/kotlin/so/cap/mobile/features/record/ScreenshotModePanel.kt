package so.cap.mobile.features.record

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons

/** Android needs a moment to get Cap out of the way, so a screenshot never fires at once. */
internal const val SHORTEST_SCREENSHOT_DELAY = 3

/** What Screenshot mode shows under the dial. There is room for three. */
@Composable
internal fun screenshotChoices(onImport: () -> Unit): RecorderChoices =
    RecorderChoices(
        "screenshot",
        listOf(
            RecorderChoice(
                "import",
                stringResource(R.string.screenshot_import_short),
                CapIcons.ImageAdd,
                description = stringResource(R.string.screenshot_import),
                onClick = onImport,
            )
        ),
    )
