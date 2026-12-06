package so.cap.mobile.features.screenshot

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapLargeNumericReadout
import so.cap.mobile.designsystem.CapNumericSize
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapTextAction
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun ScreenshotShareContent(
    width: Int,
    height: Int,
    onCopy: () -> Unit,
    onShare: () -> Unit,
    onSave: () -> Unit,
    onUpload: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier.fillMaxWidth()) {
        CapLargeNumericReadout(
            value = stringResource(R.string.screenshot_dimensions, width, height),
            size = CapNumericSize.Option,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.testTag("screenshot-dimensions"),
        )
        Text(
            text = stringResource(R.string.screenshot_upload_hint),
            color = CapTheme.colors.textSecondary,
            style = CapType.body,
            modifier = Modifier.padding(top = 4.dp, bottom = 20.dp),
        )
        CapPrimaryButton(
            onClick = onUpload,
            modifier = Modifier.fillMaxWidth().testTag("screenshot-upload"),
            height = 56.dp,
        ) {
            Text(stringResource(R.string.screenshot_upload))
        }
        Row(
            modifier =
                Modifier.fillMaxWidth().height(56.dp).horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(26.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CapTextAction(
                text = stringResource(R.string.screenshot_copy),
                onClick = onCopy,
                modifier = Modifier.testTag("screenshot-copy-image"),
            )
            CapTextAction(
                text = stringResource(R.string.screenshot_share),
                onClick = onShare,
                modifier = Modifier.testTag("screenshot-share"),
            )
            CapTextAction(
                text = stringResource(R.string.screenshot_save),
                onClick = onSave,
                modifier = Modifier.testTag("screenshot-save"),
            )
        }
    }
}
