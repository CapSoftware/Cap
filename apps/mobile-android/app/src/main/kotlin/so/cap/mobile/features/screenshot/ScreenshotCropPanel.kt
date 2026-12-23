package so.cap.mobile.features.screenshot

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
fun CropPanel(model: ScreenshotEditorModel) {
    val area = model.project.visible
    val whole = model.project.whole
    val suggestions = remember(area, model.busy) { if (model.busy) null else Suggestions(model) }
    Column {
        Row(
            Modifier.fillMaxWidth()
                .heightIn(min = 48.dp)
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 16.dp),
            Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
            Alignment.CenterVertically,
        ) {
            if (suggestions == null || (suggestions.none && area == whole)) {
                Text(
                    stringResource(
                        R.string.screenshot_dimensions,
                        area.width.toInt(),
                        area.height.toInt(),
                    ),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary.monospacedDigit(),
                )
                return@Row
            }
            suggestions.statusBar?.let {
                DockAction(
                    stringResource(R.string.screenshot_cut_status_bar),
                    { model.cropTo(it) },
                    Modifier.testTag("screenshot-cut-status-bar"),
                )
            }
            suggestions.navigationBar?.let {
                DockAction(
                    stringResource(R.string.screenshot_cut_navigation_bar),
                    { model.cropTo(it) },
                    Modifier.testTag("screenshot-cut-navigation-bar"),
                )
            }
            suggestions.even?.let {
                DockAction(stringResource(R.string.screenshot_even_borders), { model.cropTo(it) })
            }
            if (area != whole)
                DockAction(stringResource(R.string.screenshot_crop_reset), model::resetCrop)
        }
        val original = whole.width / whole.height
        WordChoices(
            listOf(
                null to stringResource(R.string.screenshot_ratio_free),
                original to stringResource(R.string.screenshot_ratio_original),
                1.0 to stringResource(R.string.screenshot_ratio_square),
                4.0 / 5 to "4:5",
                3.0 / 4 to "3:4",
                9.0 / 16 to "9:16",
                16.0 / 9 to "16:9",
            ),
            model.cropRatio,
            { model.cropTo(it) },
            Modifier.align(Alignment.CenterHorizontally).padding(horizontal = 12.dp),
            tag = "screenshot-ratio",
        )
    }
}

private class Suggestions(model: ScreenshotEditorModel) {
    val statusBar = model.withoutStatusBar
    val navigationBar = model.withoutNavigationBar
    val even = model.evened
    val none = statusBar == null && navigationBar == null && even == null
}
