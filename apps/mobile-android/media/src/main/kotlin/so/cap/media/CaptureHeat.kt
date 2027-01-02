package so.cap.media

import android.content.Context
import android.os.PowerManager
import java.util.concurrent.Executor

class CaptureHeat(context: Context, writer: SegmentWriter) {
    private val power = context.getSystemService(PowerManager::class.java)
    private val listener = PowerManager.OnThermalStatusChangedListener { status ->
        writer.heated(relief(status))
    }

    init {
        power.addThermalStatusListener(Executor(Runnable::run), listener)
    }

    fun stop() = power.removeThermalStatusListener(listener)

    internal companion object {
        fun relief(status: Int): Int =
            when {
                status >= PowerManager.THERMAL_STATUS_EMERGENCY -> 3
                status == PowerManager.THERMAL_STATUS_CRITICAL -> 2
                status == PowerManager.THERMAL_STATUS_SEVERE -> 1
                else -> 0
            }
    }
}
