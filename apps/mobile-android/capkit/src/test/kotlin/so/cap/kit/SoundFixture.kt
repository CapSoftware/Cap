package so.cap.kit

import kotlin.math.PI
import kotlin.math.roundToInt
import kotlin.math.sin

/** Speech as a drawing: [spoken] stretches at talking level over a quiet room. */
internal fun sound(duration: Double, vararg spoken: Pair<Double, Double>): SoundLevels =
    SoundMeter(RATE).apply { add(samples(duration, *spoken)) }.levels()

internal fun samples(duration: Double, vararg spoken: Pair<Double, Double>): FloatArray =
    FloatArray((duration * RATE).roundToInt()) { index ->
        val time = index.toDouble() / RATE
        val level = if (spoken.any { time >= it.first && time < it.second }) 0.2 else 0.0005
        (level * sin(2 * PI * 220 * time)).toFloat()
    }

internal const val RATE = 16_000
