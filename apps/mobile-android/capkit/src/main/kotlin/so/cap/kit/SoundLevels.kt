package so.cap.kit

import kotlin.math.log10

class SoundLevels(private val powers: FloatArray, val duration: Double) {
    val count: Int
        get() = powers.size

    fun power(frame: Int): Double = powers[frame].toDouble()

    fun decibels(frame: Int): Double = decibels(power(frame))

    companion object {
        const val STEP = 0.01
        private const val SILENT_POWER = 1e-10
        private const val SILENT_DECIBELS = -100.0

        fun decibels(power: Double): Double =
            if (power <= SILENT_POWER) SILENT_DECIBELS else 10 * log10(power)
    }
}

class SoundMeter(private val rate: Int) {
    private val frame = (rate * SoundLevels.STEP).toInt()
    private var powers = FloatArray(rate)
    private var frames = 0
    private var sum = 0.0
    private var filled = 0
    private var samples = 0L

    val seconds: Double
        get() = samples.toDouble() / rate

    val measured: Int
        get() = frames

    init {
        require(frame > 0) { "The sample rate is too low to measure" }
    }

    fun add(chunk: FloatArray, count: Int = chunk.size) {
        require(count in 0..chunk.size) { "The sample count is out of range" }
        for (index in 0 until count) {
            sum += chunk[index].toDouble() * chunk[index]
            if (++filled < frame) continue
            if (frames == powers.size) powers = powers.copyOf(frames * 2)
            powers[frames++] = (sum / frame).toFloat()
            sum = 0.0
            filled = 0
        }
        samples += count
    }

    fun decibels(frame: Int): Double = SoundLevels.decibels(powers[frame].toDouble())

    fun levels(): SoundLevels = SoundLevels(powers.copyOf(frames), seconds)
}
