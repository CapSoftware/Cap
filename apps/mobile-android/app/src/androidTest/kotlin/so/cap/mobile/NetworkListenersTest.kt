package so.cap.mobile

import androidx.activity.compose.setContent
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.WorkQuery
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import so.cap.kit.CapId
import so.cap.mobile.app.online
import so.cap.mobile.features.record.rememberOnline
import so.cap.mobile.features.studio.Connection
import so.cap.mobile.features.studio.rememberConnection
import so.cap.mobile.services.CapDeletionWork
import so.cap.mobile.services.CapDeletionWorker

/** Android allows an app a hundred listeners for the network, and stops it at the next one. */
class NetworkListenersTest {
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    private val app =
        InstrumentationRegistry.getInstrumentation().targetContext.applicationContext
            as CapApplication

    @Test
    fun everyScreenAndServiceCanFollowTheNetworkAtOnce() {
        val answers = CopyOnWriteArrayList<Boolean>()
        compose.runOnUiThread {
            compose.activity.setContent {
                repeat(MANY) {
                    answers += rememberOnline().value
                    answers += rememberConnection() != Connection.NONE
                }
            }
        }
        compose.waitForIdle()
        runBlocking {
            val following = List(MANY) { launch { app.online().collect { answers += it } } }
            assertEquals(true, app.online().first())
            following.forEach { it.cancel() }
        }

        assertEquals(setOf(true), answers.toSet())
    }

    @Test
    fun manyDeletionsWaitForTheNetworkAsOne() = runBlocking {
        val ids = List(MANY) { checkNotNull(CapId.parse("manydeletions%03d".format(it))) }
        val work = CapDeletionWork(app.services.deletions, "user_with_many")
        try {
            work.schedule(ids)

            assertEquals(ids.toSet(), work.scheduled())
            assertEquals(1, waiting())

            work.cancel(ids.drop(1))
            assertEquals(ids.take(1).toSet(), work.scheduled())
            assertEquals(1, waiting())
        } finally {
            work.cancel(ids)
        }
        assertEquals(emptySet<CapId>(), work.scheduled())
        assertEquals(0, waiting())
    }

    private fun waiting() =
        WorkManager.getInstance(app)
            .getWorkInfos(
                WorkQuery.Builder.fromTags(listOf(CapDeletionWorker::class.java.name))
                    .addStates(listOf(WorkInfo.State.ENQUEUED, WorkInfo.State.RUNNING))
                    .build()
            )
            .get()
            .size

    private companion object {
        const val MANY = 120
    }
}
