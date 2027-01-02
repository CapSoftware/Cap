package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.SocialAspect
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.mobile.R

class StudioExportNewsTest {
    private val request =
        StudioExportRequest(
            StudioProject(
                id = "one",
                title = "Walkthrough",
                createdAt = 0,
                recording = StudioRecording(42.0, StudioTrack(1080, 2340)),
            ),
            listOf(SocialAspect.WIDE, SocialAspect.SQUARE),
            ExportQuality.FULL_HD,
            motionBlur = true,
        )

    @Test
    fun homeSaysHowFarAllTheFilesAre() {
        val running = StudioExportState.Running(request, 1, 0.5f, null)
        assertEquals(StudioExportNews("one", R.string.export_home_running, 75), running.news())
    }

    @Test
    fun homeSaysHowItEnded() {
        val done = StudioBatchResult.Done(emptyList())
        val ends =
            mapOf(
                StudioExportState.Finished(request, done) to R.string.export_ready,
                StudioExportState.Finished(request, done, StudioDelivery.Phone) to
                    R.string.export_saved,
                StudioExportState.Finished(request, StudioBatchResult.Failed(1)) to
                    R.string.export_stopped,
            )
        for ((state, message) in ends) assertEquals(message, state.news().message)
    }
}
