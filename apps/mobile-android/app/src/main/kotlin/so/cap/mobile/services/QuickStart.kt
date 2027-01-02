package so.cap.mobile.services

import so.cap.kit.RecorderLaunchMode

enum class QuickStartStep {
    AskConsent,
    StartInCap,
    OpenCap,
}

data class QuickStartFacts(
    val mode: RecorderLaunchMode,
    val ready: Boolean,
    val busy: Boolean,
    val cameraSource: Boolean,
    val wantsMicrophone: Boolean,
    val wantsCamera: Boolean,
    val microphone: Boolean,
    val camera: Boolean,
    val notificationsSettled: Boolean,
    val overlaySettled: Boolean,
)

fun quickStartStep(facts: QuickStartFacts): QuickStartStep {
    if (!facts.ready || facts.busy) return QuickStartStep.OpenCap
    val settled = facts.notificationsSettled && facts.overlaySettled
    val heard = !facts.wantsMicrophone || facts.microphone
    val straightAway =
        when (facts.mode) {
            RecorderLaunchMode.SCREENSHOT -> true
            RecorderLaunchMode.INSTANT -> !facts.cameraSource && settled && heard
            RecorderLaunchMode.STUDIO -> settled && heard && (!facts.wantsCamera || facts.camera)
        }
    return if (straightAway) QuickStartStep.AskConsent else QuickStartStep.StartInCap
}
