package so.cap.mobile.features.home

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun UploadBanner(
    job: UploadJob,
    uploads: UploadCenter,
    session: SessionModel,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val phase = job.phase
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(20.dp),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
    ) {
        Row(
            modifier = Modifier.padding(14.dp),
            horizontalArrangement = Arrangement.spacedBy(14.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val (icon, tint) =
                when (phase) {
                    is UploadPhase.Failed -> R.drawable.ic_warning to CapTheme.colors.warning
                    is UploadPhase.Done -> R.drawable.ic_check_circle to CapTheme.colors.success
                    else -> R.drawable.ic_upload_file to MaterialTheme.colorScheme.primary
                }
            Icon(
                painterResource(icon),
                contentDescription = null,
                tint = tint,
                modifier = Modifier.size(36.dp),
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    text =
                        when (phase) {
                            UploadPhase.Preparing -> stringResource(R.string.upload_preparing)
                            is UploadPhase.Uploading ->
                                stringResource(R.string.upload_uploading, job.fileName)
                            UploadPhase.Finishing -> stringResource(R.string.upload_finishing)
                            is UploadPhase.Done -> stringResource(R.string.upload_done)
                            is UploadPhase.Failed -> stringResource(R.string.upload_failed)
                        },
                    style = CapType.subheadline,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text =
                        when (phase) {
                            UploadPhase.Preparing ->
                                stringResource(R.string.upload_preparing_detail)
                            is UploadPhase.Uploading ->
                                stringResource(
                                    R.string.upload_uploading_detail,
                                    (phase.fraction * 100).roundToInt(),
                                )
                            UploadPhase.Finishing ->
                                stringResource(R.string.upload_finishing_detail)
                            is UploadPhase.Done -> stringResource(R.string.upload_done_detail)
                            is UploadPhase.Failed -> phase.message
                        },
                    style = CapType.footnote,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                if (job.isActive) {
                    val fraction by
                        animateFloatAsState(job.fraction.toFloat(), tween(200), label = "upload")
                    LinearProgressIndicator(
                        progress = { fraction },
                        modifier = Modifier.fillMaxWidth().padding(top = 2.dp),
                    )
                }
            }
            val shareUrl = (phase as? UploadPhase.Done)?.shareUrl ?: job.shareUrl
            if (shareUrl != null && phase !is UploadPhase.Failed) {
                IconButton(
                    onClick = {
                        copyLink(context, shareUrl, session.toasts)
                        if (phase is UploadPhase.Done) uploads.dismiss(job)
                    }
                ) {
                    Icon(
                        painterResource(R.drawable.ic_link),
                        contentDescription = stringResource(R.string.upload_copy_link),
                    )
                }
            }
            if (!job.isActive) {
                IconButton(onClick = { uploads.dismiss(job) }) {
                    Icon(
                        painterResource(R.drawable.ic_close),
                        contentDescription = stringResource(R.string.upload_dismiss),
                    )
                }
            }
        }
    }
}
