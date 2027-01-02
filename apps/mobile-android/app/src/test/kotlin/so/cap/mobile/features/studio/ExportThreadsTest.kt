package so.cap.mobile.features.studio

import java.io.IOException
import java.util.concurrent.CountDownLatch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class ExportThreadsTest {
    private val never = CountDownLatch(1)

    @Test
    fun picturesThatFailAreWhatFailedThoughTheSoundIsStoppedAfterThem() {
        val broken = IOException("pictures")
        val sounding = CountDownLatch(1)
        var stopped = false
        val thrown =
            assertThrows(IOException::class.java) {
                beside(
                    "sound",
                    {},
                    other = {
                        sounding.countDown()
                        try {
                            never.await()
                        } catch (error: InterruptedException) {
                            stopped = true
                            throw error
                        }
                    },
                ) {
                    sounding.await()
                    throw broken
                }
            }
        assertSame(broken, thrown)
        assertTrue(stopped)
        assertFalse(Thread.interrupted())
    }

    @Test
    fun soundThatFailsStopsThePicturesAndIsWhatFailed() {
        val broken = IOException("sound")
        val thrown =
            assertThrows(IOException::class.java) {
                beside("sound", {}, other = { throw broken }) { never.await() }
            }
        assertSame(broken, thrown)
        assertFalse(Thread.interrupted())
    }

    @Test
    fun soundThatFailsAfterThePicturesAreDoneIsStillSeen() {
        val broken = IOException("sound")
        val drawn = CountDownLatch(1)
        val thrown =
            assertThrows(IOException::class.java) {
                beside(
                    "sound",
                    {},
                    other = {
                        drawn.await()
                        throw broken
                    },
                ) {
                    drawn.countDown()
                }
            }
        assertSame(broken, thrown)
    }

    @Test
    fun bothAreDoneWhenItReturns() {
        val done = mutableListOf<String>()
        val drawn = CountDownLatch(1)
        beside(
            "sound",
            {},
            other = {
                drawn.await()
                done += "sound"
            },
        ) {
            done += "pictures"
            drawn.countDown()
        }
        assertEquals(listOf("pictures", "sound"), done)
    }
}
