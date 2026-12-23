package so.cap.mobile.features.screenshot

import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.studio.EditorAction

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
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(
            stringResource(R.string.screenshot_dimensions, width, height),
            Modifier.testTag("screenshot-dimensions"),
            style = CapType.control,
            color = Color.White,
        )
        Text(
            stringResource(R.string.screenshot_upload_hint),
            style = CapType.secondary,
            color = CapTheme.colors.onCanvasSecondary,
        )
        EditorAction(
            stringResource(R.string.screenshot_upload),
            onUpload,
            Modifier.fillMaxWidth().heightIn(min = 56.dp).testTag("screenshot-upload"),
            icon = CapIcons.ArrowUp,
            background = CapTheme.colors.action,
        )
        OutputRow(
            CapIcons.Copy,
            stringResource(R.string.screenshot_copy),
            "screenshot-copy-image",
            onCopy,
        )
        OutputRow(
            CapIcons.Share,
            stringResource(R.string.screenshot_share),
            "screenshot-share",
            onShare,
        )
        OutputRow(
            CapIcons.Download,
            stringResource(R.string.screenshot_save),
            "screenshot-save",
            onSave,
        )
    }
}

@Composable
private fun OutputRow(@DrawableRes icon: Int, label: String, tag: String, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 52.dp)
            .testTag(tag)
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = onClick),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(painterResource(icon), null, tint = Color.White)
        Text(label, style = CapType.bodyText, color = Color.White)
    }
}
