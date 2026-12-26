package so.cap.mobile.features.record

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.RecordingRescue
import so.cap.mobile.designsystem.CapIcons

/** The ways out for a recording that didn't upload. The first is the one most likely to work. */
@Composable
internal fun rescueActions(
    item: RecentRecording,
    coordinator: RecordingCoordinator,
): List<RecorderChoice> {
    val rescue = item.rescue
    val retry =
        RecorderChoice(
            "retry",
            stringResource(R.string.after_try_again),
            CapIcons.Replay,
            enabled = item.durationSeconds != null,
            tag = "afterRetry",
            onClick = coordinator::retryAfter,
        )
    val startOver =
        RecorderChoice(
            "start-over",
            stringResource(R.string.after_new_cap),
            CapIcons.Upload,
            tag = "afterNewCap",
            onClick = coordinator::uploadAfterAsNewCap,
        )
    val saved = rescue.saving == RecordingRescue.Saving.DONE
    val save =
        RecorderChoice(
            "save",
            stringResource(
                when (rescue.saving) {
                    RecordingRescue.Saving.NO -> R.string.after_save
                    RecordingRescue.Saving.RUNNING -> R.string.after_saving
                    RecordingRescue.Saving.DONE -> R.string.after_saved
                }
            ),
            if (saved) CapIcons.Check else CapIcons.Download,
            enabled = rescue.saving == RecordingRescue.Saving.NO,
            tag = "afterSave",
            onClick = coordinator::saveAfter,
        )
    return buildList {
        if (rescue.startOver) add(startOver)
        // Trying again only helps with a limit once something was done about it, so the video
        // itself comes first there.
        if (rescue.retry && !rescue.limited) add(retry)
        if (rescue.save) add(save)
        if (rescue.retry && rescue.limited) add(retry)
    }
}

internal fun RecorderChoice.asAction() =
    RecorderAction(
        label,
        ActionGlyph.Icon(icon),
        ActionTone.Go,
        enabled = enabled,
        tag = checkNotNull(tag),
        onClick = onClick,
    )
