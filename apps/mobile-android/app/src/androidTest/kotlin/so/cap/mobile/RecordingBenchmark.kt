package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.os.Debug
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.system.Os
import android.system.OsConstants
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.Collections
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.RecordingUploadEvent
import so.cap.mobile.services.ScreenRecordingService
import so.cap.mobile.services.ScreenRecordingState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

@RunWith(AndroidJUnit4::class)
class RecordingBenchmark {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val arguments = InstrumentationRegistry.getArguments()
    private val seconds = arguments.getString("seconds")?.toLong() ?: 10
    private val runs = arguments.getString("runs")?.toInt() ?: 3
    private val countdown = arguments.getString("countdown")?.toInt() ?: 3
    private val microphone = arguments.getString("microphone") != "false"
    private val out = File(app.getExternalFilesDir(null), "benchmark").apply { mkdirs() }

    @Before
    fun onlyWhenAsked() {
        assumeTrue(arguments.getString("capBenchmark") == "true")
        shell("appops set ${app.packageName} PROJECT_MEDIA allow")
        recordWithoutTheOverlay(app)
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        for (permission in
            listOf(
                Manifest.permission.CAMERA,
                Manifest.permission.RECORD_AUDIO,
                Manifest.permission.POST_NOTIFICATIONS,
            )) {
            automation.grantRuntimePermission(app.packageName, permission)
        }
        app.services.settings.run {
            setRecordingCountdownSeconds(countdown)
            setRecordingCameraOn(false)
            setRecordingMicrophoneOn(microphone)
        }
        runBlocking {
            app.services.settings.recordingDefaults.first {
                it.countdownSeconds == countdown && it.microphoneOn == microphone && !it.cameraOn
            }
        }
    }

    @Test
    fun studio() {
        app.services.studioProjects.removeAll()
        repeat(runs) { run ->
            val relay = relay()
            val scenario = launch(relay)
            compose.onNode(hasContentDescription("Studio Mode")).performClick()
            val result = JSONObject()
            val watch = watch(result)
            tap(result)
            runBlocking {
                withTimeout(20_000) {
                    StudioRecordingService.current.first { it is StudioRecordingState.Recording }
                }
            }
            scenario.moveToState(Lifecycle.State.CREATED)
            measure(result)
            result.put("stopAt", SystemClock.uptimeMillis())
            StudioRecordingService.stop(app)
            val saved = runBlocking {
                withTimeout(120_000) {
                    StudioRecordingService.current.first { it is StudioRecordingState.Saved }
                }
                    as StudioRecordingState.Saved
            }
            result.put("usableAt", SystemClock.uptimeMillis())
            watch()
            app.services.studioProjects
                .screen(saved.projectId)
                .copyTo(File(out, "studio-$run.mp4"), true)
            save("studio-$run", result)
            StudioRecordingService.opened(saved.projectId)
            scenario.close()
            relay.close()
            app.services.studioProjects.removeAll()
        }
    }

    @Test
    fun instant() {
        repeat(runs) { run ->
            val relay = relay()
            relay.createsRecordings = true
            val scenario = launch(relay)
            compose.onNode(hasTestTag("recording-source")).performClick()
            compose.onNode(hasText("Screen") and hasTestTag("source-SCREEN")).performClick()
            val result = JSONObject()
            val watch = watch(result)
            tap(result)
            runBlocking {
                withTimeout(20_000) {
                    ScreenRecordingService.current.first { it is ScreenRecordingState.Recording }
                }
            }
            scenario.moveToState(Lifecycle.State.CREATED)
            measure(result)
            result.put("stopAt", SystemClock.uptimeMillis())
            ScreenRecordingService.stop(app)
            runBlocking {
                withTimeout(60_000) {
                    ScreenRecordingService.current.first { it == ScreenRecordingState.Idle }
                }
                result.put("savedAt", SystemClock.uptimeMillis())
                withTimeout(60_000) { relay.completed.await() }
            }
            result.put("usableAt", SystemClock.uptimeMillis())
            watch()
            for (track in listOf("video", "audio")) {
                File(out, "instant-$run-$track.mp4").outputStream().use { file ->
                    relay.stored.keys
                        .filter { it.startsWith("segments/$track/") }
                        .sortedBy { if (it.endsWith("init.mp4")) "" else it }
                        .forEach { file.write(relay.stored.getValue(it)) }
                }
            }
            save("instant-$run", result)
            scenario.close()
            relay.close()
        }
    }

    private fun relay() =
        FixtureRelay(arguments.getString("capFixtureUrl") ?: "http://localhost:4310")

    private fun launch(relay: FixtureRelay): ActivityScenario<MainActivity> {
        val scenario =
            ActivityScenario.launch<MainActivity>(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.waitUntil(20_000) {
            compose
                .onAllNodes(hasContentDescription("Start recording"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        return scenario
    }

    private fun tap(result: JSONObject) {
        compose.waitUntil(20_000) {
            compose
                .onAllNodes(hasContentDescription("Start recording") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        result.put("tapAt", SystemClock.uptimeMillis())
        compose.onNode(hasContentDescription("Start recording")).performClick()
    }

    private fun watch(result: JSONObject): () -> Unit {
        val scope = MainScope()
        val states = JSONArray()
        val uploads = Collections.synchronizedList(mutableListOf<JSONObject>())
        fun note(state: Any) {
            synchronized(states) {
                states.put(
                    JSONObject()
                        .put("at", SystemClock.uptimeMillis())
                        .put("wallOffset", System.currentTimeMillis() - SystemClock.uptimeMillis())
                        .put("state", state.toString())
                )
            }
        }
        scope.launch(Dispatchers.Default) { ScreenRecordingService.current.collect(::note) }
        scope.launch(Dispatchers.Default) { StudioRecordingService.current.collect(::note) }
        scope.launch(Dispatchers.Default) {
            app.services.recordingUploads.events.collect {
                val event = JSONObject().put("at", SystemClock.uptimeMillis())
                when (it) {
                    is RecordingUploadEvent.Progress ->
                        event.put("uploaded", it.uploaded).put("total", it.total)
                    else -> event.put("event", it.javaClass.simpleName)
                }
                uploads += event
            }
        }
        var longest = 0L
        val stall =
            scope.launch(Dispatchers.Default) {
                while (true) {
                    delay(STALL_PROBE_MILLIS)
                    val asked = SystemClock.uptimeMillis()
                    val answered = withContext(Dispatchers.Main) { SystemClock.uptimeMillis() }
                    longest = maxOf(longest, answered - asked)
                }
            }
        return {
            stall.cancel()
            scope.cancel()
            result.put("states", states)
            result.put("uploads", JSONArray(uploads.toList()))
            result.put("longestMainStall", longest)
        }
    }

    private fun measure(result: JSONObject) {
        SystemClock.sleep(1_500)
        val before = threads()
        val bytes = stat("art.gc.bytes-allocated")
        val objects = stat("art.gc.objects-allocated")
        val from = SystemClock.uptimeMillis()
        SystemClock.sleep(seconds * 1_000)
        val elapsed = SystemClock.uptimeMillis() - from
        val after = threads()
        result.put("measuredMillis", elapsed)
        result.put("allocatedBytes", stat("art.gc.bytes-allocated") - bytes)
        result.put("allocatedObjects", stat("art.gc.objects-allocated") - objects)
        val cpu = JSONObject()
        for ((name, ticks) in after) cpu.put(name, ticks - (before[name] ?: 0))
        result.put("cpuMillis", cpu)
    }

    private fun stat(name: String) = Debug.getRuntimeStat(name).toLong()

    private fun threads(): Map<String, Long> {
        val tick = 1_000 / Os.sysconf(OsConstants._SC_CLK_TCK)
        val totals = sortedMapOf<String, Long>()
        for (task in File("/proc/self/task").listFiles().orEmpty()) {
            val stat =
                try {
                    File(task, "stat").readText()
                } catch (_: java.io.IOException) {
                    continue
                }
            val name = stat.substringAfter('(').substringBeforeLast(')')
            val fields = stat.substringAfterLast(") ").split(' ')
            totals.merge(name, (fields[11].toLong() + fields[12].toLong()) * tick, Long::plus)
        }
        return totals
    }

    private fun save(name: String, result: JSONObject) =
        File(out, "$name.json").writeText(result.toString(1))

    private fun shell(command: String) {
        ParcelFileDescriptor.AutoCloseInputStream(
                InstrumentationRegistry.getInstrumentation()
                    .uiAutomation
                    .executeShellCommand(command)
            )
            .use { it.readBytes() }
    }

    private companion object {
        const val STALL_PROBE_MILLIS = 40L
    }
}
