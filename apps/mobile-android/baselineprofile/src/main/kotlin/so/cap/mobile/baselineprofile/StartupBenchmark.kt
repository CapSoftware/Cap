package so.cap.mobile.baselineprofile

import android.os.SystemClock
import androidx.benchmark.macro.CompilationMode
import androidx.benchmark.macro.StartupMode
import androidx.benchmark.macro.StartupTimingMetric
import androidx.benchmark.macro.junit4.MacrobenchmarkRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.baselineprofile.Journeys.launchApp

@RunWith(AndroidJUnit4::class)
class StartupBenchmark {
    @get:Rule val rule = MacrobenchmarkRule()

    @Test fun cold() = measure(StartupMode.COLD)

    @Test fun warm() = measure(StartupMode.WARM)

    @Test fun hot() = measure(StartupMode.HOT)

    @Test fun coldWithoutProfile() = measure(StartupMode.COLD, CompilationMode.None())

    private fun measure(
        mode: StartupMode,
        compilation: CompilationMode = CompilationMode.Partial(),
    ) =
        rule.measureRepeated(
            packageName = Journeys.target,
            metrics = listOf(StartupTimingMetric()),
            compilationMode = compilation,
            startupMode = mode,
            iterations = Journeys.iterations(20),
            setupBlock = { pressHome() },
        ) {
            launchApp()
            // Home's content can come a few frames after the first one. This only has to outlast it.
            SystemClock.sleep(CONTENT_WINDOW)
        }

    private companion object {
        const val CONTENT_WINDOW = 1_000L
    }
}
