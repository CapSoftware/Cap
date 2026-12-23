package so.cap.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import so.cap.kit.CapSummary
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.record.ActionGlyph
import so.cap.mobile.features.record.ActionTone
import so.cap.mobile.features.record.BubbleCorner
import so.cap.mobile.features.record.CameraFlip
import so.cap.mobile.features.record.CameraSeat
import so.cap.mobile.features.record.CaptureMode
import so.cap.mobile.features.record.DelayControl
import so.cap.mobile.features.record.DialClock
import so.cap.mobile.features.record.RecordSource
import so.cap.mobile.features.record.RecorderAction
import so.cap.mobile.features.record.RecorderChoice
import so.cap.mobile.features.record.RecorderChoices
import so.cap.mobile.features.record.RecorderDialMode
import so.cap.mobile.features.record.RecorderHeader
import so.cap.mobile.features.record.RecorderHint
import so.cap.mobile.features.record.RecorderHome
import so.cap.mobile.features.record.RecorderNotice
import so.cap.mobile.features.record.RecorderVisualPhase
import so.cap.mobile.features.record.SourceChoice
import so.cap.mobile.features.record.StageForm
import so.cap.mobile.features.record.dialWords
import so.cap.mobile.features.record.recordingChoices
import so.cap.mobile.features.record.screenshotChoices

/** The recorder's one screen with its state in a test's hands instead of a service's. */
internal class RecorderHomeSample {
    var mode by mutableStateOf(CaptureMode.INSTANT)
    var phase by mutableStateOf(RecorderVisualPhase.Idle)
    var fromCamera by mutableStateOf(false)
    var microphoneOn by mutableStateOf<Boolean?>(true)
    var delay by mutableStateOf(0)
    var elapsedMillis by mutableLongStateOf(0L)
    var notice by mutableStateOf<RecorderNotice?>(null)
    var failed by mutableStateOf(false)
    var almostFull by mutableStateOf(false)
    var latestCap by mutableStateOf<CapSummary?>(null)
    var countdownEnds by mutableLongStateOf(0L)
    var corner by mutableStateOf(BubbleCorner.BottomEnd)

    private val live
        get() = phase == RecorderVisualPhase.Live || phase == RecorderVisualPhase.Paused

    private val idle
        get() = phase == RecorderVisualPhase.Idle

    private val afterChoices =
        RecorderChoices(
            "after",
            listOf(
                RecorderChoice("copy", "Copy", CapIcons.Copy, tag = "afterCopy") {},
                RecorderChoice("another", "Record again", CapIcons.Replay) {},
                RecorderChoice("open", "Open", CapIcons.Play, tag = "afterOpenCap") {},
            ),
        )

    private val clock: DialClock
        get() =
            when (phase) {
                RecorderVisualPhase.Countdown -> DialClock.Counting(countdownEnds)
                RecorderVisualPhase.Live,
                RecorderVisualPhase.Paused -> DialClock.Running(this, true, { elapsedMillis })
                RecorderVisualPhase.Saving,
                RecorderVisualPhase.After -> DialClock.Filling(elapsedMillis / 1000, 0f)
                RecorderVisualPhase.Idle -> DialClock.Resting(delay)
            }

    private fun primary(): RecorderAction? =
        when {
            phase == RecorderVisualPhase.Saving -> null
            phase == RecorderVisualPhase.After ->
                RecorderAction("Share", null, ActionTone.Go, tag = "afterShare") {}
            phase == RecorderVisualPhase.Countdown ->
                RecorderAction("Cancel", null, ActionTone.Quiet) {}
            live ->
                RecorderAction(
                    "Stop",
                    ActionGlyph.Stop,
                    ActionTone.Strong,
                    description = "Stop recording",
                ) {}
            notice != null -> RecorderAction("Allow camera", null, ActionTone.Go) {}
            else ->
                RecorderAction(
                    "Record screen",
                    ActionGlyph.Record,
                    ActionTone.Go,
                    description = "Start recording",
                ) {}
        }

    @Composable
    fun Content() {
        val finder = fromCamera && notice == null && (idle || live)
        RecorderHome(
            modes =
                listOf(
                    RecorderDialMode("INSTANT", "Instant Mode", "Instant", idle),
                    RecorderDialMode("STUDIO", "Studio Mode", "Studio", idle),
                    RecorderDialMode("SCREENSHOT", "Screenshot Mode", "Screenshot", idle),
                ),
            mode = mode.name,
            onMode = { mode = CaptureMode.valueOf(it) },
            phase = phase,
            form =
                when {
                    phase == RecorderVisualPhase.After -> StageForm.Ring
                    !finder -> StageForm.Dial
                    live -> StageForm.FinderLive
                    else -> StageForm.Finder
                },
            clock = clock,
            words =
                dialWords(
                    phase,
                    mode,
                    straightAway = delay == 0,
                    nearLimit = false,
                    videoOnly = live && fromCamera && microphoneOn == null,
                    preparing = false,
                ),
            primary = primary(),
            leading =
                if (!live) null
                else
                    RecorderAction(
                        "Pause",
                        null,
                        ActionTone.Quiet,
                        description = "Pause recording",
                        tag = "recorder-pause",
                    ) {},
            choices =
                if (mode == CaptureMode.SCREENSHOT)
                    screenshotChoices(wholePage = true, onWholePage = {}, onImport = {})
                else if (phase == RecorderVisualPhase.After) afterChoices
                else if (!idle && !live) RecorderChoices("starting", emptyList())
                else
                    recordingChoices(
                        key = "${mode.name}-$fromCamera-$live",
                        flip =
                            if (fromCamera) CameraFlip(back = false, enabled = true) {} else null,
                        source =
                            if (live) null
                            else
                                SourceChoice(
                                    if (fromCamera) RecordSource.CAMERA else RecordSource.SCREEN,
                                    RecordSource.entries,
                                ) {},
                        live = live,
                        camera = if (live || fromCamera) null else true,
                        onCamera = {},
                        microphoneOn = microphoneOn,
                        soundsWhenMuted = false,
                        onMicrophone = {},
                        onDiscard = null,
                    ),
            header = RecorderHeader(latestCap, "Richie McIlroy", {}, {}, {}),
            delay =
                if (!idle || notice != null) null
                else
                    DelayControl(
                        delay,
                        0,
                        "Start delay",
                        "$delay seconds",
                        "Clear",
                        { delay = it },
                    ),
            hints =
                buildList {
                    if (almostFull)
                        add(
                            RecorderHint(
                                "storage",
                                "About a minute of space left",
                                CapIcons.Warning,
                                "recorder-storage",
                                urgent = true,
                            ) {}
                        )
                    if (failed)
                        add(
                            RecorderHint(
                                "failed",
                                "1 failed upload",
                                CapIcons.Replay,
                                "failedRecordings",
                            ) {}
                        )
                    if (notice != null)
                        add(RecorderHint("screen", "Use screen", CapIcons.Phone, "useScreen") {})
                },
            camera =
                if (!idle || fromCamera || mode == CaptureMode.SCREENSHOT) null
                else CameraSeat(corner, { corner = it }, {}, false) { Box(it) },
            finder = if (!finder) null else ({ Box(it.fillMaxSize().background(Color.Black)) }),
            notice = notice,
        )
    }
}
