package so.cap.media

import kotlin.math.min

// An encoder that can't take pictures as fast as they come leaves whoever hands them over waiting,
// so that is what counts as falling behind. How long a picture takes to come out says nothing: an
// encoder can be slow to answer and still lose nothing. Falling behind only lowers the bitrate,
// because the wait already spaces the pictures out and a lower frame rate would lose more of them.
// Only heat lowers the frame rate.
internal class CaptureGovernor {
    class Step(val bitrate: Double, val divisor: Int)

    private var pressure = 0
    private var heat = 0
    private var windowUs: Long? = null
    private var busyUs = 0L
    private var fullWindows = 0
    private var calmSinceUs: Long? = null
    private var raisedAtUs = Long.MIN_VALUE
    private var patienceUs = FIRST_PATIENCE_US

    var step = HEAT.first()
        private set

    fun encoded(nowUs: Long, handingOverUs: Long): Boolean {
        val since = windowUs ?: return false.also { open(nowUs, handingOverUs) }
        val elapsed = nowUs - since
        if (elapsed < WINDOW_US) return false
        val busy = (handingOverUs - busyUs).toDouble() / elapsed
        val changed = if (busy >= FULL) full(nowUs) else easier(busy, since, nowUs)
        open(nowUs, handingOverUs)
        return changed && settle()
    }

    fun heated(level: Int): Boolean {
        heat = level.coerceIn(0, HEAT.lastIndex)
        return settle()
    }

    private fun settle(): Boolean {
        val before = step
        val bitrate = min(PRESSURE[pressure], HEAT[heat].bitrate)
        val divisor = HEAT[heat].divisor
        if (bitrate == before.bitrate && divisor == before.divisor) return false
        step = Step(bitrate, divisor)
        return true
    }

    private fun open(nowUs: Long, handingOverUs: Long) {
        windowUs = nowUs
        busyUs = handingOverUs
    }

    private fun full(nowUs: Long): Boolean {
        calmSinceUs = null
        fullWindows += 1
        if (fullWindows < FULL_WINDOWS || pressure == PRESSURE.lastIndex) return false
        if (raisedAtUs != Long.MIN_VALUE && nowUs - raisedAtUs < patienceUs) {
            patienceUs = min(patienceUs * 2, LONGEST_PATIENCE_US)
        }
        pressure += 1
        fullWindows = 0
        return true
    }

    private fun easier(busy: Double, sinceUs: Long, nowUs: Long): Boolean {
        fullWindows = 0
        if (busy > CALM) {
            calmSinceUs = null
            return false
        }
        val since = calmSinceUs ?: sinceUs.also { calmSinceUs = it }
        if (pressure == 0 || nowUs - since < patienceUs) return false
        pressure -= 1
        raisedAtUs = nowUs
        calmSinceUs = nowUs
        return true
    }

    private companion object {
        val PRESSURE = listOf(1.0, 0.75, 0.6)
        val HEAT = listOf(Step(1.0, 1), Step(0.75, 1), Step(0.6, 2), Step(0.45, 3))
        const val WINDOW_US = 500_000L
        const val FULL_WINDOWS = 2
        const val FULL = 0.7
        const val CALM = 0.35
        const val FIRST_PATIENCE_US = 8_000_000L
        const val LONGEST_PATIENCE_US = 120_000_000L
    }
}
