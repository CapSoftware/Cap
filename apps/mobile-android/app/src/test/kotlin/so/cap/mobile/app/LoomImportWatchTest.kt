package so.cap.mobile.app

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.testTimeSource
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapApi
import so.cap.mobile.app.ApiServer.Companion.json

@OptIn(ExperimentalCoroutinesApi::class)
class LoomImportWatchTest {
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun api(upload: String): CapApi {
        val started = ApiServer { json(Samples.statuses("cap_loom" to upload)) }
        server = started
        return CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
    }

    @Test
    fun anImportThatNeverFinishesIsClearedWhenTheChecksRunOut() = runTest {
        val api = api(Samples.processing(40))
        val shown = mutableListOf<LiveState>()
        var cleared = false

        followLoomImport(
            api,
            "cap_loom",
            { state, _ -> shown += state },
            { cleared = true },
            testTimeSource,
        )

        assertEquals(
            LOOM_IMPORT_CHECKS,
            checkNotNull(server).count("POST", "/api/mobile/caps/statuses"),
        )
        assertTrue(shown.all { it.phase == LivePhase.Importing })
        assertTrue(cleared)
    }

    @Test
    fun aFinishedImportStaysInTheShadeAsDone() = runTest {
        val api = api(Samples.upload("complete"))
        val shown = mutableListOf<LiveState>()
        var cleared = false

        followLoomImport(
            api,
            "cap_loom",
            { state, _ -> shown += state },
            { cleared = true },
            testTimeSource,
        )

        assertEquals(1, checkNotNull(server).count("POST", "/api/mobile/caps/statuses"))
        assertEquals(LivePhase.Done, shown.last().phase)
        assertFalse(cleared)
    }
}
