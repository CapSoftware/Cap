package so.cap.mobile.services

import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.kit.RecorderLaunchMode

class QuickStartTest {
    private val facts =
        QuickStartFacts(
            mode = RecorderLaunchMode.INSTANT,
            ready = true,
            busy = false,
            cameraSource = false,
            wantsMicrophone = true,
            wantsCamera = true,
            microphone = true,
            camera = true,
            notificationsSettled = true,
            overlaySettled = true,
        )

    @Test
    fun everythingDecidedGoesStraightToConsent() {
        for (mode in RecorderLaunchMode.entries) {
            assertEquals(QuickStartStep.AskConsent, quickStartStep(facts.copy(mode = mode)))
        }
    }

    @Test
    fun signedOutOrAlreadyRecordingOpensCapWithoutStarting() {
        assertEquals(QuickStartStep.OpenCap, quickStartStep(facts.copy(ready = false)))
        assertEquals(QuickStartStep.OpenCap, quickStartStep(facts.copy(busy = true)))
    }

    @Test
    fun anythingStillToAskIsAskedInCap() {
        val asks =
            listOf(
                facts.copy(microphone = false),
                facts.copy(notificationsSettled = false),
                facts.copy(overlaySettled = false),
                facts.copy(cameraSource = true),
                facts.copy(mode = RecorderLaunchMode.STUDIO, camera = false),
            )
        for (missing in asks) {
            assertEquals("$missing", QuickStartStep.StartInCap, quickStartStep(missing))
        }
    }

    @Test
    fun whatTheRecordingDoesNotUseIsNeverAskedFor() {
        val straight =
            listOf(
                facts.copy(wantsMicrophone = false, microphone = false),
                facts.copy(camera = false),
                facts.copy(mode = RecorderLaunchMode.STUDIO, wantsCamera = false, camera = false),
                facts.copy(
                    mode = RecorderLaunchMode.SCREENSHOT,
                    microphone = false,
                    notificationsSettled = false,
                    overlaySettled = false,
                ),
            )
        for (allowed in straight) {
            assertEquals("$allowed", QuickStartStep.AskConsent, quickStartStep(allowed))
        }
    }
}
