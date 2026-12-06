package so.cap.mobile.app

import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.CapId

@OptIn(ExperimentalCoroutinesApi::class)
class LiveUpdateTest {
    private val expected =
        mapOf(
            LiveKind.Video to listOf("Uploading · 42%", "Uploading in the background"),
            LiveKind.Image to listOf("Uploading photo · 42%", "Uploading photo in the background"),
            LiveKind.Loom to
                listOf("Importing from Loom · 42%", "Importing from Loom in the background"),
            LiveKind.Recording to
                listOf("Uploading recording · 42%", "Uploading recording in the background"),
        )

    @Test
    fun everyKindAndPhaseGivesTheIosStatusLine() {
        for (kind in LiveKind.entries) {
            val (moving, stale) = expected.getValue(kind)
            for (phase in LivePhase.entries) {
                val state = LiveState(phase, 0.42, message = "Storage said no")
                val fresh = LiveCopy.status(kind, state, stale = false)
                val old = LiveCopy.status(kind, state, stale = true)
                val line =
                    when (phase) {
                        LivePhase.Preparing -> "Getting ready" to "Getting ready"
                        LivePhase.Uploading,
                        LivePhase.Importing -> moving to stale
                        LivePhase.Finishing -> "Finishing up" to "Finishing up"
                        LivePhase.Done -> "Ready to share" to "Ready to share"
                        LivePhase.Failed -> "Storage said no" to "Storage said no"
                    }
                assertEquals("$kind $phase", line, fresh to old)
            }
        }
        assertEquals(
            "Upload failed",
            LiveCopy.status(LiveKind.Video, LiveState(LivePhase.Failed), stale = false),
        )
    }

    @Test
    fun anActiveCopiedUploadLeadsWithItsPercentAndSaysTheLinkIsCopied() {
        val state =
            LiveState(
                LivePhase.Uploading,
                0.64,
                capId = "cap_up0",
                shareUrl = "https://cap.so/s/cap_up0",
                linkCopied = true,
            )

        assertEquals("64%", LiveCopy.headline("Checkout bug repro", state))
        assertEquals(
            "Uploading Checkout bug repro. The link is already copied.",
            LiveCopy.body("Checkout bug repro", LiveKind.Recording, state, stale = false),
        )
    }

    @Test
    fun anActiveUploadWithoutACopiedLinkDoesNotClaimItWasCopied() {
        val state = LiveState(LivePhase.Uploading, 0.64)

        assertEquals(
            "Uploading Clip.",
            LiveCopy.body("Clip", LiveKind.Video, state, stale = false),
        )
    }

    @Test
    fun aStalledUploadStillNamesItsFile() {
        val state = LiveState(LivePhase.Uploading, 0.64, capId = "cap_up0", linkCopied = true)

        assertEquals(
            "Uploading Clip in the background.",
            LiveCopy.body("Clip", LiveKind.Video, state, stale = true),
        )
        assertEquals(
            "Importing Demo from Loom in the background.",
            LiveCopy.body("Demo", LiveKind.Loom, LiveState(LivePhase.Importing, 0.3), stale = true),
        )
    }

    @Test
    fun aLoomImportNamesTheCapItIsImporting() {
        assertEquals(
            "Importing Demo from Loom.",
            LiveCopy.body(
                "Demo",
                LiveKind.Loom,
                LiveState(LivePhase.Importing, 0.3),
                stale = false,
            ),
        )
    }

    @Test
    fun percentagesRoundAndStayInRange() {
        assertEquals(13, LiveState(LivePhase.Uploading, 0.125).percent)
        assertEquals(100, LiveState(LivePhase.Uploading, 1.4).percent)
        assertEquals(0, LiveState(LivePhase.Uploading, -0.2).percent)
    }

    @Test
    fun recordingCopyMatchesTheScreenRecordingActivity() {
        assertEquals(
            "Recording your screen",
            RecordingCopy.title(withCamera = false, stopping = false),
        )
        assertEquals(
            "Recording screen and camera",
            RecordingCopy.title(withCamera = true, stopping = false),
        )
        assertEquals(
            "Saving your recording",
            RecordingCopy.title(withCamera = true, stopping = true),
        )
        assertEquals(
            "Recording your screen. Stop here or from the pill.",
            RecordingCopy.detail(stopping = false),
        )
        assertEquals("Saving your recording", RecordingCopy.detail(stopping = true))
    }

    @Test
    fun aPausedRecordingSaysNothingIsBeingRecorded() {
        assertEquals(
            "Paused. Nothing is being recorded.",
            RecordingCopy.detail(stopping = false, paused = true),
        )
        assertEquals(
            "Paused. Nothing is being recorded.",
            RecordingCopy.detail(stopping = false, studio = true, paused = true),
        )
        assertEquals("Saving your recording", RecordingCopy.detail(stopping = true, paused = true))
    }

    @Test
    fun capLinksOpenTheCap() {
        assertEquals("cap://s/cap_up0", capLink(checkNotNull(CapId.parse("cap_up0"))))
    }

    private fun TestScope.recorder(shown: MutableList<String>) =
        LiveUpdate(backgroundScope, testScheduler.timeSource) { state, stale ->
            shown += "${state.phase} ${state.percent}${if (stale) " stale" else ""}"
        }

    @Test
    fun uploadingUpdatesWaitForTwoPercentOrTwoSeconds() = runTest {
        val shown = mutableListOf<String>()
        val live = recorder(shown)

        live.update(LiveState(LivePhase.Uploading, 0.10))
        live.update(LiveState(LivePhase.Uploading, 0.11))
        live.update(LiveState(LivePhase.Uploading, 0.115))
        advanceTimeBy(1.seconds)
        live.update(LiveState(LivePhase.Uploading, 0.13))
        advanceTimeBy(1.seconds)
        live.update(LiveState(LivePhase.Uploading, 0.135))
        advanceTimeBy(1.seconds)
        live.update(LiveState(LivePhase.Uploading, 0.136))
        live.update(LiveState(LivePhase.Uploading, 0.137), force = true)
        live.update(LiveState(LivePhase.Finishing, 1.0))
        live.stop()

        assertEquals(
            listOf("Uploading 10", "Uploading 13", "Uploading 14", "Uploading 14", "Finishing 100"),
            shown,
        )
    }

    @Test
    fun anUploadWithoutNewsFor45SecondsReadsAsInTheBackground() = runTest {
        val shown = mutableListOf<String>()
        val live = recorder(shown)

        live.update(LiveState(LivePhase.Uploading, 0.5))
        advanceTimeBy(44.seconds)
        runCurrent()
        live.update(LiveState(LivePhase.Uploading, 0.6))
        advanceTimeBy(45.seconds)
        runCurrent()
        live.update(LiveState(LivePhase.Importing, 0.7), force = true)
        advanceTimeBy(30.seconds)
        live.stop()
        advanceTimeBy(30.seconds)
        runCurrent()
        live.update(LiveState(LivePhase.Done, 1.0))
        advanceTimeBy(60.seconds)
        runCurrent()

        assertEquals(
            listOf(
                "Uploading 50",
                "Uploading 60",
                "Uploading 60 stale",
                "Importing 70",
                "Done 100",
            ),
            shown,
        )
    }
}
