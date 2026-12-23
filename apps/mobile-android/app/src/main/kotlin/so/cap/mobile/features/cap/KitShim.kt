package so.cap.mobile.features.cap

import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.SpringSpec
import androidx.compose.animation.core.spring
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.hapticfeedback.HapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import so.cap.mobile.designsystem.CapMotion

internal fun <T> CapMotion.snappy(): SpringSpec<T> = spring(0.9f, 900f)

internal fun <T> CapMotion.smooth(): SpringSpec<T> = spring(0.92f, Spring.StiffnessMediumLow)

internal fun <T> CapMotion.gentle(): SpringSpec<T> = spring(1f, Spring.StiffnessLow)

internal fun <T> CapMotion.bouncy(): SpringSpec<T> = spring(0.55f, 420f)

internal class CapHaptics(private val feedback: HapticFeedback) {
    fun tick() = feedback.performHapticFeedback(HapticFeedbackType.SegmentFrequentTick)

    fun detent() = feedback.performHapticFeedback(HapticFeedbackType.SegmentTick)

    fun confirm() = feedback.performHapticFeedback(HapticFeedbackType.Confirm)

    fun reject() = feedback.performHapticFeedback(HapticFeedbackType.Reject)
}

@Composable
internal fun rememberCapHaptics(): CapHaptics {
    val feedback = LocalHapticFeedback.current
    return remember(feedback) { CapHaptics(feedback) }
}
