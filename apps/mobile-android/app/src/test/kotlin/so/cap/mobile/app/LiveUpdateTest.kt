package so.cap.mobile.app

import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.CapId

@OptIn(ExperimentalCoroutinesApi::class)
class LiveUpdateTest {
    private val moving = LiveState(LivePhase.Uploading, 0.64)
    private val copied =
        LiveState(
            LivePhase.Uploading,
            0.64,
            capId = "cap_up0",
            shareUrl = "https://cap.so/s/cap_up0",
            linkCopied = true,
        )

    @Test
    fun oneLineFollowsAnUploadFromStartToLink() {
        fun line(phase: LivePhase, linkCopied: Boolean) =
            LiveCopy.line(
                LiveKind.Recording,
                LiveState(phase, 0.42, message = "Storage said no", linkCopied = linkCopied),
                stale = false,
            )
        assertEquals(
            listOf(
                "Getting ready, link copied",
                "Waiting for a connection, link copied",
                "42% uploaded, link copied",
                "42% imported from Loom, link copied",
                "Finishing up, link copied",
                "Link copied",
                "Storage said no",
            ),
            LivePhase.entries.map { line(it, linkCopied = true) },
        )
        assertEquals("Ready to share", line(LivePhase.Done, linkCopied = false))
        assertEquals(
            "Upload failed",
            LiveCopy.line(LiveKind.Video, LiveState(LivePhase.Failed), stale = false),
        )
    }

    @Test
    fun anUploadWithoutACopiedLinkDoesNotClaimItWasCopied() {
        assertEquals("64% uploaded", LiveCopy.line(LiveKind.Video, moving, stale = false))
        assertEquals(
            "64% uploaded, link copied",
            LiveCopy.line(LiveKind.Video, copied, stale = false),
        )
    }

    @Test
    fun aStalledUploadDropsThePercentItCannotVouchFor() {
        assertEquals(
            "Uploading in the background, link copied",
            LiveCopy.line(LiveKind.Video, copied, stale = true),
        )
        assertEquals(
            "Importing from Loom in the background",
            LiveCopy.line(LiveKind.Loom, LiveState(LivePhase.Importing, 0.3), stale = true),
        )
    }

    @Test
    fun aLoomImportNeverClaimsACopiedLink() {
        assertEquals(
            "30% imported from Loom",
            LiveCopy.line(
                LiveKind.Loom,
                LiveState(LivePhase.Importing, 0.3, linkCopied = true),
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
        assertEquals("Your link is ready when you stop", RecordingCopy.detail(stopping = false))
        assertEquals(
            "Ready to edit when you stop",
            RecordingCopy.detail(stopping = false, studio = true),
        )
        assertEquals(
            "Cap couldn't take the upload. It's kept on this phone.",
            RecordingCopy.detail(stopping = false, refused = true),
        )
        assertNull(RecordingCopy.detail(stopping = true, refused = true))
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
        assertEquals(
            "Paused at 01:24. Nothing is being recorded.",
            RecordingCopy.detail(stopping = false, paused = true, clock = "01:24"),
        )
        assertNull(RecordingCopy.detail(stopping = true, paused = true))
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
