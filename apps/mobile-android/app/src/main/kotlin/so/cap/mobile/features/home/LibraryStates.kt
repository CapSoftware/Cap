package so.cap.mobile.features.home

import android.text.format.Formatter
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.mobile.R
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.OutgoingCap
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.SkeletonBlock
import so.cap.mobile.designsystem.SkeletonText
import so.cap.mobile.designsystem.drawCapHand
import so.cap.mobile.designsystem.shimmering

@Composable
internal fun LibraryEmptyState(
    key: LibraryKey,
    onRecord: (() -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val folder = key.folderId != null
    val personal = key.scope == LibraryScope.Personal
    LibraryMessage(
        title =
            stringResource(
                when {
                    folder -> R.string.home_folder_empty_title
                    personal -> R.string.library_empty_title
                    else -> R.string.home_empty_title
                }
            ),
        message =
            stringResource(
                when {
                    folder && personal -> R.string.library_add_in_folder
                    folder -> R.string.library_empty_shared_folder
                    personal -> R.string.library_empty_personal
                    else -> R.string.home_empty_space
                }
            ),
        modifier = modifier,
        action = onRecord?.let { stringResource(R.string.add_record) to it },
        picture = { UnrecordedPicture(Modifier.widthIn(max = 420.dp).fillMaxWidth()) },
    )
}

@Composable
internal fun LibraryMessage(
    title: String,
    message: String,
    modifier: Modifier = Modifier,
    action: Pair<String, () -> Unit>? = null,
    secondAction: Pair<String, () -> Unit>? = null,
    picture: (@Composable () -> Unit)? = null,
) {
    Column(
        modifier.fillMaxWidth().padding(vertical = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        if (picture != null) Box(Modifier.padding(bottom = 28.dp)) { picture() }
        Text(
            title,
            Modifier.semantics {
                heading()
                liveRegion = LiveRegionMode.Polite
            },
            color = CapTheme.colors.onCanvas,
            style = CapType.panelHeading,
            textAlign = TextAlign.Center,
        )
        Text(
            message,
            Modifier.padding(top = 8.dp).widthIn(max = 360.dp),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
            textAlign = TextAlign.Center,
        )
        if (action != null) {
            CapButton(action.first, action.second, Modifier.padding(top = 24.dp))
        }
        if (secondAction != null) {
            CapButton(
                secondAction.first,
                secondAction.second,
                Modifier.padding(top = 8.dp),
                style = CapButtonStyle.Quiet,
            )
        }
    }
}

// The picture a first recording will fill: an empty frame, its minutes marked, the hand at zero.
@Composable
private fun UnrecordedPicture(modifier: Modifier) {
    val colors = CapTheme.colors
    Box(modifier.aspectRatio(16f / 9f).background(colors.panel, PictureShape)) {
        Text(
            "0:00",
            Modifier.align(Alignment.Center).clearAndSetSemantics {},
            color = colors.onCanvas,
            style = CapType.metric,
        )
        Canvas(Modifier.fillMaxSize()) {
            val inset = 24.dp.toPx()
            val ticks = 30
            val step = (size.width - inset * 2) / ticks
            val bottom = size.height - 18.dp.toPx()
            repeat(ticks + 1) { index ->
                val height = if (index % 5 == 0) 12.dp.toPx() else 6.dp.toPx()
                val width = 1.5.dp.toPx()
                drawRect(
                    colors.mutedControl,
                    Offset(inset + step * index - width / 2, bottom - height),
                    Size(width, height),
                )
            }
            drawCapHand(Offset(inset, bottom + 4.dp.toPx()), 38.dp.toPx(), colors.playhead)
        }
    }
}

@Composable
internal fun UploadTile(
    job: UploadJob,
    ownFrame: ImageBitmap?,
    isOffline: Boolean,
    onRetry: () -> Unit,
    onStop: () -> Unit,
    onChooseFile: (() -> Unit)?,
    onGiveUp: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val phase = job.phase
    val failed = phase as? UploadPhase.Failed
    val progress =
        when (phase) {
            is UploadPhase.Uploading -> CapProgress(phase.fraction.toFloat())
            UploadPhase.Preparing,
            is UploadPhase.Failed -> null
            UploadPhase.Finishing,
            is UploadPhase.Done -> CapProgress(1f)
        }
    val percent = ((phase as? UploadPhase.Uploading)?.fraction ?: 0.0) * 100
    val kept = job.keptBytes
    val status =
        when {
            phase is UploadPhase.Failed ->
                stringResource(R.string.library_upload_failed, phase.message)
            phase is UploadPhase.Done -> stringResource(R.string.upload_done)
            isOffline && kept != null ->
                stringResource(
                    R.string.library_waiting_kept,
                    Formatter.formatShortFileSize(LocalContext.current, kept),
                )
            job.isHeldUp -> stringResource(R.string.library_held_up)
            phase is UploadPhase.Uploading ->
                stringResource(R.string.upload_uploading_detail, percent.toInt())
            phase == UploadPhase.Finishing -> stringResource(R.string.upload_finishing)
            else -> stringResource(R.string.library_preparing_upload)
        }
    if (failed != null) {
        FailedUpload(
            job.fileName,
            status,
            ownFrame,
            if (job.canRetry) R.string.home_try_again to onRetry
            else onChooseFile?.let { R.string.library_pick_again to it },
            onGiveUp,
            modifier,
        )
        return
    }
    val isWaiting = isOffline || job.isHeldUp
    LeavingTile(
        job.fileName,
        status,
        ownFrame,
        progress.takeUnless { isWaiting },
        modifier,
        onStop = onStop.takeIf { !isWaiting && job.isActive },
        actions =
            if (!isWaiting) null
            else
                ({
                    if (!isOffline)
                        LibraryTextButton(stringResource(R.string.home_try_again), onRetry)
                    LibraryTextButton(stringResource(R.string.library_upload_give_up), onGiveUp)
                }),
    )
}

/** A recording made with no network: Cap has no page for it yet, but it is all here. */
@Composable
internal fun UnsentTile(
    cap: OutgoingCap,
    ownFrame: ImageBitmap?,
    onOpen: () -> Unit,
    modifier: Modifier = Modifier,
) {
    LeavingTile(
        cap.title,
        cap.failure?.let { stringResource(R.string.library_upload_failed, it) }
            ?: if (cap.isWaiting) stringResource(R.string.library_waiting_for_network)
            else stringResource(R.string.upload_uploading_detail, (cap.fraction * 100).toInt()),
        ownFrame,
        CapProgress(cap.fraction.toFloat()).takeUnless { cap.isWaiting || cap.failure != null },
        modifier.clickable(role = Role.Button, onClick = onOpen),
        cap.durationSeconds,
        hasFailed = cap.failure != null,
    )
}

@Composable
private fun LeavingTile(
    title: String,
    status: String,
    ownFrame: ImageBitmap?,
    progress: CapProgress?,
    modifier: Modifier,
    durationSeconds: Double? = null,
    hasFailed: Boolean = false,
    onStop: (() -> Unit)? = null,
    actions: (@Composable () -> Unit)? = null,
) {
    Column(modifier.fillMaxWidth()) {
        Box(
            Modifier.fillMaxWidth()
                .aspectRatio(16f / 9f)
                .clip(PictureShape)
                .pictureProgress(progress.takeIf { ownFrame != null })
        ) {
            UploadPicture(ownFrame, progress)
            CapFormat.duration(durationSeconds)?.let {
                PictureLabel(
                    it,
                    Modifier.align(Alignment.BottomEnd),
                    spoken = stringResource(R.string.thumbnail_duration_label, it),
                )
            }
        }
        Box(Modifier.padding(top = 8.dp).fillMaxWidth()) {
            Column {
                Text(
                    title,
                    Modifier.padding(end = 38.dp),
                    color = CapTheme.colors.onCanvas,
                    style = CapType.rowTitle.balanced(),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    status,
                    Modifier.padding(top = 1.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    color =
                        if (hasFailed) CapTheme.colors.warning
                        else CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary,
                )
            }
            if (onStop != null) {
                CapIconButton(
                    CapIcons.Close,
                    stringResource(R.string.library_stop_upload),
                    onClick = onStop,
                    tint = CapTheme.colors.onCanvasSecondary,
                    modifier = Modifier.align(Alignment.TopEnd).offset(x = 14.dp, y = (-10).dp),
                )
            }
        }
        if (actions != null) {
            Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) { actions() }
        }
    }
}

@Composable
private fun UploadPicture(ownFrame: ImageBitmap?, progress: CapProgress? = null) {
    if (ownFrame == null) {
        BlankPicture(Modifier.fillMaxSize(), progress = progress)
    } else {
        Image(
            ownFrame,
            contentDescription = null,
            Modifier.fillMaxSize(),
            contentScale = ContentScale.Crop,
        )
    }
}

@Composable
private fun FailedUpload(
    name: String,
    status: String,
    ownFrame: ImageBitmap?,
    action: Pair<Int, () -> Unit>?,
    onDismiss: () -> Unit,
    modifier: Modifier,
) {
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Box(Modifier.width(112.dp).aspectRatio(16f / 9f).clip(PictureShape)) {
            UploadPicture(ownFrame)
        }
        Column(Modifier.weight(1f)) {
            Text(
                name,
                color = CapTheme.colors.onCanvas,
                style = CapType.control.balanced(),
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                status,
                Modifier.padding(top = 1.dp).semantics { liveRegion = LiveRegionMode.Polite },
                color = CapTheme.colors.warning,
                style = CapType.secondary,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                if (action != null) LibraryTextButton(stringResource(action.first), action.second)
                LibraryTextButton(stringResource(R.string.upload_dismiss), onDismiss)
            }
        }
    }
}

@Composable
internal fun LibraryTextButton(text: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier
            .clickable(role = Role.Button, onClick = onClick)
            .defaultMinSize(minHeight = CapTheme.touchTarget),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(text, color = CapTheme.colors.link, style = CapType.control)
    }
}

@Composable
internal fun LibrarySkeleton(modifier: Modifier = Modifier, columns: Int = 2) {
    val label = stringResource(R.string.home_loading)
    Column(
        modifier.fillMaxSize().clipToBounds().shimmering().clearAndSetSemantics {
            contentDescription = label
        },
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        if (columns == 2) SkeletonTile(Modifier.fillMaxWidth())
        repeat(4) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                repeat(columns) { SkeletonTile(Modifier.weight(1f)) }
            }
        }
    }
}

@Composable
private fun SkeletonTile(modifier: Modifier) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        SkeletonBlock(Modifier.fillMaxWidth().aspectRatio(16f / 9f))
        SkeletonText("Weekly review", CapType.control)
        SkeletonText("Today, 12 views", CapType.caption)
    }
}
