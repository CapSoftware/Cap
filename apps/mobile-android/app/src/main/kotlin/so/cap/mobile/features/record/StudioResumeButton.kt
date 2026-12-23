package so.cap.mobile.features.record

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme

@Composable
fun StudioResumeButton(onClick: () -> Unit, modifier: Modifier = Modifier) {
    val colors = CapTheme.colors
    BoxWithConstraints(modifier) {
        val compact = maxWidth < 256.dp
        RecorderRow(
            stringResource(
                if (compact) R.string.record_resume_edit else R.string.studio_panel_resume
            ),
            Modifier.testTag("studio-resume")
                .clip(RoundedCornerShape(12.dp))
                .clickable(role = Role.Button, onClick = onClick),
            color = colors.link,
            leading = { RecorderIcon(CapIcons.Library, colors.link) },
            trailing = { if (!compact) RecorderIcon(CapIcons.ChevronRight, colors.link) },
        )
    }
    RecorderDivider()
}
