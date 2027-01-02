package so.cap.mobile.features.screenshot

import androidx.compose.animation.core.animate
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.towards
import so.cap.mobile.designsystem.CapMotion

/** A new frame grows out from behind the picture, and an old one goes back there. */
class FrameMotion(start: BackgroundConfiguration) {
    private var from = start
    var to = start
        private set

    var part by mutableFloatStateOf(1f)
        private set

    val leaving: BackgroundConfiguration?
        get() = if (part >= 1f) null else arriving.copy(source = from.source, device = from.device)

    val arriving: BackgroundConfiguration
        get() = if (part >= 1f) to else from.towards(to, part.toDouble())

    fun aim(next: BackgroundConfiguration, held: Boolean) {
        if (next == to) return
        val now = arriving
        from = if (part < 0.5f) now.copy(source = from.source, device = from.device) else now
        to = next
        part = if (held) 1f else 0f
    }

    suspend fun run() {
        if (part >= 1f) return
        animate(part, 1f, animationSpec = CapMotion.smooth()) { value, _ ->
            part = value.coerceIn(0f, 1f)
        }
    }
}

@Composable
fun rememberFrameMotion(target: BackgroundConfiguration, held: Boolean): FrameMotion {
    val motion = remember { FrameMotion(target) }
    motion.aim(target, held)
    LaunchedEffect(target) { motion.run() }
    return motion
}
