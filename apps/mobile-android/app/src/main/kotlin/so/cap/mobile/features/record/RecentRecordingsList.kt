package so.cap.mobile.features.record

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.app.RecordingCoordinator

private val Ready = Color(0xFF34C759)
private val Failed = Color(0xFFFF9500)

@Composable
fun RecentRecordingsList(
    coordinator: RecordingCoordinator,
    onOpenCap: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        for (item in coordinator.recent.take(RecordingCoordinator.SHOWN)) {
            RecentRow(item, coordinator, onOpenCap)
        }
    }
}

@Composable
private fun RecentRow(
    item: RecentRecording,
    coordinator: RecordingCoordinator,
    onOpenCap: (String) -> Unit,
) {
    val capId = item.capId
    val open = stringResource(R.string.recent_open)
    Row(
        Modifier.fillMaxWidth()
            .height(52.dp)
            .clip(CircleShape)
            .background(Color.White.copy(alpha = 0.16f))
            .clickable(enabled = capId != null, onClickLabel = open, role = Role.Button) {
                capId?.let(onOpenCap)
            }
            .padding(start = 12.dp, end = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(30.dp), contentAlignment = Alignment.Center) { Status(item.status) }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(
                stringResource(
                    if (item.screen) R.string.recent_screen_recording
                    else R.string.recent_camera_recording
                ),
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = Color.White,
            )
            Text(
                detail(item),
                style = MaterialTheme.typography.bodySmall,
                color = Color.White.copy(alpha = 0.6f),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (item.shareUrl != null) {
            SmallButton(
                icon = if (item.linkCopied) R.drawable.ic_check else R.drawable.ic_link,
                label =
                    stringResource(
                        if (item.linkCopied) R.string.recent_link_copied
                        else R.string.recent_copy_link
                    ),
            ) {
                coordinator.copyLink(item)
            }
        }
        if (item.status is RecentStatus.Failed) {
            SmallButton(R.drawable.ic_close, stringResource(R.string.recent_dismiss)) {
                coordinator.dismiss(item)
            }
        }
    }
}

@Composable
private fun Status(status: RecentStatus) {
    when (status) {
        is RecentStatus.Uploading ->
            CircularProgressIndicator(
                progress = { status.fraction.toFloat().coerceAtLeast(0.04f) },
                modifier = Modifier.size(24.dp),
                color = Color.White,
                trackColor = Color.White.copy(alpha = 0.25f),
                strokeWidth = 3.dp,
            )
        RecentStatus.Ready ->
            Icon(
                painterResource(R.drawable.ic_check_circle),
                contentDescription = null,
                modifier = Modifier.size(26.dp),
                tint = Ready,
            )
        is RecentStatus.Failed ->
            Icon(
                painterResource(R.drawable.ic_warning),
                contentDescription = null,
                modifier = Modifier.size(22.dp),
                tint = Failed,
            )
    }
}

@Composable
private fun detail(item: RecentRecording): String =
    when (val status = item.status) {
        is RecentStatus.Uploading -> {
            val percent = (status.fraction * 100).roundToInt()
            stringResource(
                if (item.linkCopied) R.string.recent_uploading_copied
                else R.string.recent_uploading,
                percent,
            )
        }
        RecentStatus.Ready ->
            stringResource(
                if (item.linkCopied) R.string.recent_ready_copied else R.string.recent_ready
            )
        is RecentStatus.Failed -> status.message
    }

@Composable
private fun SmallButton(icon: Int, label: String, onClick: () -> Unit) {
    Box(
        Modifier.size(36.dp)
            .clip(CircleShape)
            .clickable(role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(18.dp),
            tint = Color.White,
        )
    }
}
