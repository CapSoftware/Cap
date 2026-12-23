package so.cap.media

import kotlin.math.max
import kotlin.math.min

// When the encoder can't take pictures as fast as they come, whoever hands them over is left
// waiting, and pictures are lost at random. Lowering the bitrate first and then the frame rate,
// evenly, keeps the motion regular. How long a picture takes to come out says nothing about this:
// an
// encoder can be slow to answer and still lose nothing.
internal class CaptureGovernor(private val fps: Int) {
    class Step(val bitrate: Double, val divisor: Int)

    private var pressure = 0
    private var heat = 0
    private var windowUs: Long? = null
    private var busyUs = 0L
    private var pictures = 0
    private var fullWindows = 0
    private var calmSinceUs: Long? = null
    private var raisedAtUs = Long.MIN_VALUE
    private var patienceUs = FIRST_PATIENCE_US

    val step: Step
        get() = STEPS[max(pressure, heat)]

    fun encoded(nowUs: Long, handingOverUs: Long): Boolean {
        val since = windowUs ?: return false.also { open(nowUs, handingOverUs) }
        pictures += 1
        val elapsed = nowUs - since
        if (elapsed < WINDOW_US) return false
        val before = step
        val busy = (handingOverUs - busyUs).toDouble() / elapsed
        val rate = pictures * 1_000_000.0 / elapsed
        if (busy >= FULL) full(nowUs, rate) else easier(busy, since, nowUs)
        open(nowUs, handingOverUs)
        return step !== before
    }

    fun heated(level: Int): Boolean {
        val before = step
        heat = level.coerceIn(0, STEPS.lastIndex)
        return step !== before
    }

    private fun open(nowUs: Long, handingOverUs: Long) {
        windowUs = nowUs
        busyUs = handingOverUs
        pictures = 0
    }

    private fun full(nowUs: Long, rate: Double) {
        calmSinceUs = null
        fullWindows += 1
        if (fullWindows < FULL_WINDOWS || pressure == STEPS.lastIndex) return
        val next = STEPS[pressure + 1].divisor
        val slower = next > STEPS[pressure].divisor
        if (slower && rate > fps.toDouble() / next * MOST_LOST) return
        if (raisedAtUs != Long.MIN_VALUE && nowUs - raisedAtUs < patienceUs) {
            patienceUs = min(patienceUs * 2, LONGEST_PATIENCE_US)
        }
        pressure += 1
        fullWindows = 0
    }

    private fun easier(busy: Double, sinceUs: Long, nowUs: Long) {
        fullWindows = 0
        if (busy > CALM) {
            calmSinceUs = null
        } else if (pressure > 0) {
            val since = calmSinceUs ?: sinceUs.also { calmSinceUs = it }
            if (nowUs - since >= patienceUs) {
                pressure -= 1
                raisedAtUs = nowUs
                calmSinceUs = nowUs
            }
        }
    }

    private companion object {
        val STEPS = listOf(Step(1.0, 1), Step(0.75, 1), Step(0.6, 2), Step(0.45, 3))
        const val WINDOW_US = 500_000L
        const val FULL_WINDOWS = 2
        const val FULL = 0.7
        const val CALM = 0.35
        const val MOST_LOST = 1.2
        const val FIRST_PATIENCE_US = 8_000_000L
        const val LONGEST_PATIENCE_US = 120_000_000L
    }
}
