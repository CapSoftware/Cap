package so.cap.mobile.designsystem

import android.media.AudioAttributes
import android.os.Build
import android.os.SystemClock
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.VibrationEffect.Composition
import android.os.Vibrator
import android.view.HapticFeedbackConstants
import android.view.View
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalView

@Composable
fun rememberCapHaptics(): CapHaptics {
    val view = LocalView.current
    return remember(view) { CapHaptics(view) }
}

class CapHaptics(private val view: View) {
    private val vibrator = view.context.getSystemService(Vibrator::class.java)
    private var lastTick = 0L

    fun tick() {
        if (tooSoon()) return
        if (!play(Step(Composition.PRIMITIVE_LOW_TICK, 0.35f))) {
            perform(HapticFeedbackConstants.CLOCK_TICK)
        }
    }

    fun detent() {
        if (tooSoon()) return
        if (!play(Step(Composition.PRIMITIVE_TICK, 0.7f)))
            perform(HapticFeedbackConstants.CLOCK_TICK)
    }

    fun confirm() {
        if (
            !play(
                Step(Composition.PRIMITIVE_TICK, 0.5f),
                Step(Composition.PRIMITIVE_CLICK, 0.8f, 60),
            )
        ) {
            perform(
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) HapticFeedbackConstants.CONFIRM
                else HapticFeedbackConstants.CONTEXT_CLICK
            )
        }
    }

    fun reject() {
        if (
            !play(
                Step(Composition.PRIMITIVE_CLICK, 0.7f),
                Step(Composition.PRIMITIVE_CLICK, 0.5f, 70),
                Step(Composition.PRIMITIVE_CLICK, 0.3f, 70),
            )
        ) {
            perform(
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) HapticFeedbackConstants.REJECT
                else HapticFeedbackConstants.LONG_PRESS
            )
        }
    }

    fun start() {
        if (
            !play(
                Step(Composition.PRIMITIVE_QUICK_RISE, 0.5f),
                Step(Composition.PRIMITIVE_CLICK, 1f),
            )
        ) {
            perform(HapticFeedbackConstants.LONG_PRESS)
        }
    }

    fun stop() {
        if (
            !play(
                Step(Composition.PRIMITIVE_CLICK, 0.9f),
                Step(Composition.PRIMITIVE_QUICK_FALL, 0.5f),
            )
        ) {
            perform(HapticFeedbackConstants.LONG_PRESS)
        }
    }

    private fun tooSoon(): Boolean {
        val now = SystemClock.uptimeMillis()
        if (now - lastTick < MIN_TICK_GAP_MILLIS) return true
        lastTick = now
        return false
    }

    private fun perform(constant: Int) {
        view.performHapticFeedback(constant)
    }

    private fun play(vararg steps: Step): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return false
        return playComposition(steps)
    }

    @RequiresApi(Build.VERSION_CODES.R)
    private fun playComposition(steps: Array<out Step>): Boolean {
        val vibrator = vibrator ?: return false
        if (!view.isHapticFeedbackEnabled) return true
        if (steps.any { !vibrator.areAllPrimitivesSupported(it.primitive) }) return false
        val composition = VibrationEffect.startComposition()
        steps.forEach { composition.addPrimitive(it.primitive, it.scale, it.delay) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            vibrator.vibrate(
                composition.compose(),
                VibrationAttributes.createForUsage(VibrationAttributes.USAGE_TOUCH),
            )
        } else {
            @Suppress("DEPRECATION")
            vibrator.vibrate(
                composition.compose(),
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
                    .build(),
            )
        }
        return true
    }

    private class Step(val primitive: Int, val scale: Float, val delay: Int = 0)

    private companion object {
        const val MIN_TICK_GAP_MILLIS = 24L
    }
}
