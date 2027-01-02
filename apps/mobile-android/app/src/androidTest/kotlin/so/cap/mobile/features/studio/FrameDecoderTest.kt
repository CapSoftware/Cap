package so.cap.mobile.features.studio

import android.graphics.Color
import androidx.core.graphics.get
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import kotlin.math.abs
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.CapApplication
import so.cap.mobile.solidVideo

@RunWith(AndroidJUnit4::class)
class FrameDecoderTest {
    private val sampler = FrameSampler(36, 64)
    private lateinit var video: File

    @Before
    fun makeVideo() {
        video =
            solidVideo(
                ApplicationProvider.getApplicationContext<CapApplication>(),
                "followed",
                360,
                640,
                listOf(Color.RED to 1_000L, Color.BLUE to 1_000L),
            )
    }

    @After
    fun removeVideo() {
        video.delete()
    }

    @Test
    fun aDecoderThatHasJustOpenedFollowsAtOnce() {
        for (spare in listOf(false, true)) {
            repeat(OPENINGS) { opening ->
                val colour = inTime("Opening $opening, spare $spare") { followed(spare, 1_500_000) }
                assertTrue("%08x".format(colour), near(colour, Color.BLUE))
            }
        }
    }

    @Test
    fun followingBackwardsGivesTheEarlierPicture() {
        val colours =
            inTime("Going back") {
                checkNotNull(FrameDecoder.open(video, spare = false)).use { decoder ->
                    listOf(1_500_000L, 300_000L, 1_700_000L).map {
                        checkNotNull(decoder.follow(it, sampler))[18, 32]
                    }
                }
            }
        assertEquals(
            listOf(Color.BLUE, Color.RED, Color.BLUE),
            colours.map { if (near(it, Color.BLUE)) Color.BLUE else Color.RED },
        )
    }

    private fun followed(spare: Boolean, time: Long): Int =
        checkNotNull(FrameDecoder.open(video, spare)).use {
            checkNotNull(it.follow(time, sampler))[18, 32]
        }

    private fun <T> inTime(what: String, work: () -> T): T {
        val done = CompletableFuture<T>()
        Thread({ done.complete(work()) }, what).apply { isDaemon = true }.start()
        return try {
            done.get(LONGEST_SECONDS, TimeUnit.SECONDS)
        } catch (late: TimeoutException) {
            throw AssertionError("$what gave no picture", late)
        }
    }

    private fun near(colour: Int, wanted: Int): Boolean =
        abs(Color.red(colour) - Color.red(wanted)) < SLACK &&
            abs(Color.green(colour) - Color.green(wanted)) < SLACK &&
            abs(Color.blue(colour) - Color.blue(wanted)) < SLACK

    private companion object {
        const val OPENINGS = 30
        const val LONGEST_SECONDS = 10L
        const val SLACK = 60
    }
}
