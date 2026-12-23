package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun UploadBanner(
    job: UploadJob,
    uploads: UploadCenter,
    session: SessionModel,
    destination: String?,
    onChooseFile: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val phase = job.phase
    val url = ((phase as? UploadPhase.Done)?.shareUrl ?: job.shareUrl)?.let(SafeUrl::web)
    val status =
        when (phase) {
            UploadPhase.Preparing -> stringResource(R.string.library_preparing_upload)
            is UploadPhase.Uploading -> stringResource(R.string.library_uploading)
            UploadPhase.Finishing -> stringResource(R.string.upload_finishing)
            is UploadPhase.Done -> stringResource(R.string.upload_done)
            is UploadPhase.Failed -> stringResource(R.string.upload_failed)
        }
    Column(
        modifier = modifier.fillMaxWidth().padding(top = 16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            stringResource(R.string.library_uploads),
            modifier = Modifier.semantics { heading() },
            style = CapType.secondary,
            color = CapTheme.colors.onCanvasSecondary,
        )
        Row(
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                painterResource(
                    when (phase) {
                        is UploadPhase.Failed -> CapIcons.Warning
                        is UploadPhase.Done -> CapIcons.CheckCircle
                        else -> CapIcons.Upload
                    }
                ),
                contentDescription = null,
                tint =
                    if (phase is UploadPhase.Failed) MaterialTheme.colorScheme.error
                    else CapTheme.colors.link,
                modifier = Modifier.size(32.dp),
            )
            Column(Modifier.weight(1f)) {
                Text(
                    job.fileName,
                    style = CapType.control,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    status,
                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    style = CapType.secondary,
                    color =
                        if (phase is UploadPhase.Failed) MaterialTheme.colorScheme.error
                        else CapTheme.colors.onCanvasSecondary,
                )
            }
        }
        when (phase) {
            UploadPhase.Preparing,
            UploadPhase.Finishing ->
                LinearProgressIndicator(Modifier.fillMaxWidth(), color = CapTheme.colors.action)
            is UploadPhase.Uploading -> {
                val fraction = phase.fraction.toFloat().coerceIn(0f, 1f)
                LinearProgressIndicator(
                    progress = { fraction },
                    modifier = Modifier.fillMaxWidth(),
                    color = CapTheme.colors.action,
                )
                Text(
                    stringResource(R.string.upload_uploading_detail, (100 * fraction).roundToInt()),
                    style = CapType.secondary,
                    color = CapTheme.colors.onCanvasSecondary,
                )
            }
            is UploadPhase.Failed -> {
                Text(
                    phase.message,
                    style = CapType.secondary,
                    color = CapTheme.colors.onCanvasSecondary,
                )
                if (destination != null) {
                    Text(
                        stringResource(R.string.library_upload_destination, destination),
                        style = CapType.secondary,
                    )
                }
            }
            is UploadPhase.Done -> Unit
        }
        if ((url != null && phase !is UploadPhase.Failed) || !job.isActive) {
            FlowRow(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                if (phase is UploadPhase.Failed && destination != null) {
                    TextButton(onClick = onChooseFile) {
                        Text(
                            stringResource(R.string.library_pick_again),
                            color = CapTheme.colors.link,
                            style = CapType.control,
                        )
                    }
                } else if (url != null && phase !is UploadPhase.Failed) {
                    val copy = stringResource(R.string.upload_copy_link)
                    TextButton(
                        onClick = {
                            copyLink(context, url, session.toasts)
                            if (phase is UploadPhase.Done) uploads.dismiss(job)
                        },
                        modifier = Modifier.semantics { contentDescription = copy },
                    ) {
                        Icon(painterResource(CapIcons.Link), contentDescription = null)
                        Text(
                            copy,
                            modifier = Modifier.padding(start = 8.dp),
                            color = CapTheme.colors.link,
                            style = CapType.control,
                        )
                    }
                }
                if (!job.isActive) {
                    val dismiss = stringResource(R.string.upload_dismiss)
                    TextButton(
                        onClick = { uploads.dismiss(job) },
                        modifier = Modifier.semantics { contentDescription = dismiss },
                    ) {
                        Text(
                            dismiss,
                            color = CapTheme.colors.onCanvasSecondary,
                            style = CapType.control,
                        )
                    }
                }
            }
        }
        CapHairline()
    }
}
