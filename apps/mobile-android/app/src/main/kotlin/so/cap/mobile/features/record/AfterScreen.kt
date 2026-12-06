package so.cap.mobile.features.record

import android.content.Intent
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

private const val TICKS = 73
private const val TICK_RADIUS_FRACTION = 248f / 520f
private val RingSize = 520.dp

@Composable
fun AfterScreen(
    coordinator: RecordingCoordinator,
    onClose: () -> Unit,
    onOpenCap: (String) -> Unit,
    onRecordAnother: () -> Unit,
) {
    val item = coordinator.afterItem()
    BackHandler(onBack = onClose)
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(Modifier.fillMaxSize()) {
            Rings()
            if (item != null) {
                Content(item, coordinator, onOpenCap, onRecordAnother)
            }
            IconButton(
                onClick = onClose,
                modifier =
                    Modifier.align(Alignment.TopStart)
                        .windowInsetsPadding(WindowInsets.safeDrawing)
                        .padding(8.dp)
                        .testTag("afterClose"),
            ) {
                Icon(
                    painterResource(R.drawable.ic_close),
                    contentDescription = stringResource(R.string.after_close),
                )
            }
        }
    }
}

@Composable
private fun Content(
    item: RecentRecording,
    coordinator: RecordingCoordinator,
    onOpenCap: (String) -> Unit,
    onRecordAnother: () -> Unit,
) {
    val colors = CapTheme.colors
    val context = LocalContext.current
    var renaming by rememberSaveable { mutableStateOf(false) }
    Column(
        Modifier.fillMaxSize()
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Spacer(Modifier.height(72.dp))
        BoxWithConstraints(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
            val ringSize = minOf(RingSize, maxWidth)
            Box(Modifier.size(ringSize), contentAlignment = Alignment.Center) {
                TickRing(item.status)
                Hero(item.status, item.durationSeconds, ringSize / RingSize)
            }
        }
        Spacer(Modifier.height(8.dp))
        Text(
            stringResource(
                when (item.status) {
                    is RecentStatus.Uploading -> R.string.after_uploading
                    is RecentStatus.Ready -> R.string.after_ready
                    is RecentStatus.Failed -> R.string.after_failed
                }
            ),
            style = CapType.screenTitle,
            color = colors.text,
        )
        Spacer(Modifier.height(8.dp))
        Text(
            copy(item),
            style = CapType.body,
            color = colors.textSecondary,
            textAlign = TextAlign.Center,
        )
        item.shareUrl?.let { url ->
            Spacer(Modifier.height(8.dp))
            Text(
                url.removePrefix("https://"),
                style = CapType.metadataStrong,
                color = colors.blue,
                modifier = Modifier.testTag("afterShareUrl"),
            )
        }
        Spacer(Modifier.height(20.dp))
        when (item.status) {
            is RecentStatus.Failed ->
                CapPrimaryButton(
                    onClick = { coordinator.retryAfter() },
                    modifier = Modifier.fillMaxWidth().testTag("afterRetry"),
                    height = 52.dp,
                ) {
                    Text(stringResource(R.string.after_try_again))
                }
            else ->
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    CapPrimaryButton(
                        onClick = {
                            item.shareUrl?.let { url ->
                                val send =
                                    Intent(Intent.ACTION_SEND)
                                        .setType("text/plain")
                                        .putExtra(Intent.EXTRA_TEXT, url)
                                context.startActivity(Intent.createChooser(send, null))
                            }
                        },
                        modifier = Modifier.weight(1f).testTag("afterShare"),
                        height = 52.dp,
                        enabled = item.shareUrl != null,
                    ) {
                        Text(stringResource(R.string.after_share))
                    }
                    CapSecondaryButton(
                        onClick = { coordinator.copyLink(item) },
                        modifier = Modifier.weight(1f).testTag("afterCopy"),
                        height = 52.dp,
                        enabled = item.shareUrl != null,
                    ) {
                        Text(
                            stringResource(
                                if (item.linkCopied) R.string.after_copied
                                else R.string.after_copy_again
                            )
                        )
                    }
                }
        }
        Spacer(Modifier.height(32.dp))
        val recordAnother = stringResource(R.string.after_record_another)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(28.dp),
        ) {
            val openable = item.capId != null && item.status !is RecentStatus.Failed
            IconButton(
                onClick = { item.capId?.let(onOpenCap) },
                enabled = openable,
                modifier = Modifier.size(52.dp).testTag("afterOpenCap"),
            ) {
                Icon(
                    painterResource(R.drawable.ic_play_arrow),
                    contentDescription = stringResource(R.string.after_open_cap),
                    tint = if (openable) colors.text else colors.textSecondary,
                )
            }
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier.size(96.dp)
                        .clip(CircleShape)
                        .background(colors.text)
                        .testTag("afterRecordAnother")
                        .semantics { contentDescription = recordAnother }
                        .clickable(onClick = onRecordAnother),
            ) {
                Box(Modifier.size(30.dp).clip(CircleShape).background(colors.record))
            }
            IconButton(
                onClick = { renaming = true },
                enabled = item.capId != null,
                modifier = Modifier.size(52.dp).testTag("afterRename"),
            ) {
                Icon(
                    painterResource(R.drawable.ic_edit),
                    contentDescription = stringResource(R.string.after_rename),
                    tint = if (item.capId != null) colors.text else colors.textSecondary,
                )
            }
        }
        Spacer(Modifier.height(32.dp))
    }
    if (renaming) {
        RenameDialog(
            onDismiss = { renaming = false },
            onSave = {
                coordinator.renameAfter(it)
                renaming = false
            },
        )
    }
}

@Composable
private fun RenameDialog(onDismiss: () -> Unit, onSave: (String) -> Unit) {
    var title by rememberSaveable { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.after_rename_title)) },
        text = {
            OutlinedTextField(
                value = title,
                onValueChange = { title = it },
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("afterRenameField"),
            )
        },
        confirmButton = {
            TextButton(
                onClick = { if (title.isNotBlank()) onSave(title.trim()) },
                modifier = Modifier.testTag("afterRenameSave"),
            ) {
                Text(stringResource(R.string.after_rename_save))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.after_rename_cancel)) }
        },
    )
}

@Composable
private fun copy(item: RecentRecording): String =
    when (val status = item.status) {
        is RecentStatus.Uploading ->
            stringResource(
                when {
                    item.linkCopied -> R.string.after_uploading_copy
                    item.shareUrl == null -> R.string.after_uploading_waiting
                    else -> R.string.after_uploading_link
                },
                formatDuration(item.durationSeconds),
            )
        is RecentStatus.Ready -> stringResource(R.string.after_ready_copy)
        is RecentStatus.Failed -> status.message
    }

internal fun formatDuration(seconds: Double?): String {
    val total = (seconds ?: 0.0).roundToInt()
    return "%d:%02d".format(total / 60, total % 60)
}

@Composable
private fun Hero(status: RecentStatus, durationSeconds: Double?, scale: Float) {
    val colors = CapTheme.colors
    val numeric = CapType.hugeNumeric
    val numericStyle =
        numeric.copy(fontSize = numeric.fontSize * scale, lineHeight = numeric.lineHeight * scale)
    when (status) {
        is RecentStatus.Uploading ->
            Text(
                "${(status.fraction * 100).roundToInt()}%",
                style = numericStyle,
                color = colors.blue,
                modifier = Modifier.testTag("afterProgress"),
                maxLines = 1,
                softWrap = false,
            )
        is RecentStatus.Ready ->
            Text(
                formatDuration(durationSeconds),
                style = numericStyle,
                color = colors.text,
                modifier = Modifier.testTag("afterDuration"),
                maxLines = 1,
                softWrap = false,
            )
        is RecentStatus.Failed ->
            Icon(
                painterResource(R.drawable.ic_warning),
                contentDescription = null,
                tint = colors.warning,
                modifier = Modifier.size(96.dp),
            )
    }
}

@Composable
private fun TickRing(status: RecentStatus) {
    val colors = CapTheme.colors
    val active =
        when (status) {
            is RecentStatus.Uploading -> colors.blue
            is RecentStatus.Ready -> colors.text
            is RecentStatus.Failed -> colors.warning
        }
    val inactive = colors.mutedControl
    val fraction =
        when (status) {
            is RecentStatus.Uploading -> status.fraction.toFloat()
            is RecentStatus.Ready -> 1f
            is RecentStatus.Failed -> 1f
        }
    Canvas(Modifier.fillMaxSize()) {
        val pivot = center
        val lit = (fraction * TICKS).roundToInt()
        val tickWidth = 3.dp.toPx()
        val tickHeight = 14.dp.toPx()
        val radius = minOf(size.width, size.height) * TICK_RADIUS_FRACTION
        for (index in 0 until TICKS) {
            val degrees = -54f + index * 1.5f
            withTransform({ rotate(degrees, pivot) }) {
                drawRoundRect(
                    color = if (index < lit) active else inactive,
                    topLeft = Offset(pivot.x - tickWidth / 2, pivot.y - radius),
                    size = Size(tickWidth, tickHeight),
                    cornerRadius = CornerRadius(tickWidth / 2),
                )
            }
        }
    }
}

@Composable
private fun Rings() {
    val line = CapTheme.colors.hairline
    Canvas(Modifier.fillMaxSize()) {
        val centre = Offset(size.width / 2, size.height * 0.42f)
        for (radius in listOf(300.dp, 420.dp, 560.dp, 720.dp)) {
            drawCircle(
                color = line,
                radius = radius.toPx(),
                center = centre,
                style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()),
            )
        }
    }
}
