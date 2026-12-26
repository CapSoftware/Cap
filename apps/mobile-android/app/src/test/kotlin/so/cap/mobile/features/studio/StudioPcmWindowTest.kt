package so.cap.mobile.features.studio

import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.decoder.DecoderInputBuffer
import androidx.media3.transformer.SampleConsumer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(UnstableApi::class)
class StudioPcmWindowTest {
    private class Output : SampleConsumer {
        val buffer = DecoderInputBuffer(DecoderInputBuffer.BUFFER_REPLACEMENT_MODE_DIRECT)
        var ready = false
        var accept = false
        var ends = 0
        val samples = mutableListOf<Short>()
        val timestamps = mutableListOf<Long>()

        override fun getInputBuffer() = buffer.takeIf { ready }

        override fun queueInputBuffer(): Boolean {
            check(ready)
            if (!accept) return false
            val data = checkNotNull(buffer.data)
            if (buffer.isEndOfStream) {
                check(!data.hasRemaining())
                ends++
            } else {
                timestamps += buffer.timeUs
                while (data.hasRemaining()) samples += data.short
            }
            buffer.clear()
            return true
        }
    }

    private fun packet(consumer: SampleConsumer, first: Int): Boolean {
        val input = consumer.inputBuffer ?: return false
        input.ensureSpaceForWrite(2048)
        val data = checkNotNull(input.data)
        repeat(1024) { data.putShort((first + it).toShort()) }
        input.flip()
        input.timeUs = first * 1_000_000L / 48_000
        input.setFlags(0)
        return consumer.queueInputBuffer()
    }

    private fun end(consumer: SampleConsumer): Boolean {
        val input = consumer.inputBuffer ?: return false
        checkNotNull(input.data).limit(0)
        input.addFlag(C.BUFFER_FLAG_END_OF_STREAM)
        return consumer.queueInputBuffer()
    }

    @Test
    fun acquisitionThroughTheRendererInterfaceForwardsReadinessAndIdentity() {
        val output = Output()
        val consumer: SampleConsumer = StudioPcmWindow(output, 0, 22000, 51000)
        assertNull(consumer.inputBuffer)
        output.ready = true
        assertSame(output.buffer, consumer.inputBuffer)
        assertSame(output.buffer, consumer.inputBuffer)
        output.ready = false
        assertNull(consumer.inputBuffer)
    }

    @Test
    fun refusedPcmAndEosAreRetriedWithoutCroppingOrAdvancingTwice() {
        val output = Output()
        val consumer: SampleConsumer = StudioPcmWindow(output, 0, 22000, 51000)
        output.ready = true
        assertTrue(packet(consumer, 0))
        assertTrue(output.samples.isEmpty())

        assertFalse(packet(consumer, 1024))
        val refused = checkNotNull(consumer.inputBuffer)
        assertSame(output.buffer, refused)
        assertEquals(64, checkNotNull(refused.data).position())
        assertEquals(2048, checkNotNull(refused.data).limit())
        assertEquals(0L, refused.timeUs)
        output.ready = false
        assertNull(consumer.inputBuffer)
        output.ready = true
        assertSame(refused, consumer.inputBuffer)
        assertFalse(consumer.queueInputBuffer())
        output.accept = true
        assertTrue(consumer.queueInputBuffer())

        output.accept = false
        assertFalse(packet(consumer, 2048))
        val last = checkNotNull(consumer.inputBuffer)
        assertSame(output.buffer, last)
        assertEquals(800, checkNotNull(last.data).remaining())
        assertEquals(992 * 1_000_000L / 48_000, last.timeUs)
        output.accept = true
        assertTrue(consumer.queueInputBuffer())
        assertArrayEquals(ShortArray(1392) { (it + 1056).toShort() }, output.samples.toShortArray())
        assertEquals(listOf(0L, 20666L), output.timestamps)

        output.accept = false
        assertFalse(end(consumer))
        assertEquals(0, output.ends)
        output.ready = false
        assertFalse(end(consumer))
        output.ready = true
        assertTrue(checkNotNull(consumer.inputBuffer).isEndOfStream)
        output.accept = true
        assertTrue(end(consumer))
        assertEquals(1, output.ends)
        assertEquals(1392, output.samples.size)
    }

    @Test
    fun downstreamFailureIsNotReportedAsReadinessOrAcceptance() {
        val cause = IllegalStateException("output released")
        val output =
            object : SampleConsumer {
                private val buffer =
                    DecoderInputBuffer(DecoderInputBuffer.BUFFER_REPLACEMENT_MODE_DIRECT)

                override fun getInputBuffer() = buffer

                override fun queueInputBuffer(): Boolean = throw cause
            }
        val consumer: SampleConsumer = StudioPcmWindow(output, 0, 0, 20000)
        assertSame(cause, assertThrows(IllegalStateException::class.java) { packet(consumer, 0) })
    }

    @Test
    fun naturalEndKeepsTheLastSampleAndAddsRoundingOnceAcrossRetries() {
        val output =
            Output().apply {
                ready = true
                accept = true
            }
        val tail = checkNotNull(StudioNaturalEnd.of(4.010667, 4.010667))
        val consumer = StudioPcmWindow(output, 0, 329000, 4011000, tail)
        for (i in 14..186) assertTrue(packet(consumer, i * 1024))
        output.accept = false
        assertFalse(packet(consumer, 191488))
        val pending = checkNotNull(consumer.inputBuffer)
        assertEquals((1024 + 16) * 2, checkNotNull(pending.data).remaining())
        assertFalse(consumer.queueInputBuffer())
        output.accept = true
        assertTrue(consumer.queueInputBuffer())
        assertTrue(packet(consumer, 192512))
        output.accept = false
        assertFalse(end(consumer))
        output.accept = true
        assertTrue(consumer.queueInputBuffer())
        assertEquals(1, output.ends)
        assertEquals((191488L - 15792) * 1000000 / 48000, output.timestamps.last())
        assertArrayEquals(
            ShortArray(176720) { (15792 + it).toShort() } + ShortArray(16),
            output.samples.toShortArray(),
        )
    }

    @Test
    fun partialFinalPacketNeverExposesSamplesPastTheNaturalCutoff() {
        val output =
            Output().apply {
                ready = true
                accept = true
            }
        val tail = checkNotNull(StudioNaturalEnd.of(4.010500, 4.010500))
        assertEquals(192504L, tail.sourceEnd)
        val consumer = StudioPcmWindow(output, 0, 329000, 4011000, tail)
        for (i in 14..187) assertTrue(packet(consumer, i * 1024))
        assertTrue(end(consumer))
        assertArrayEquals(
            ShortArray(176712) { (15792 + it).toShort() } + ShortArray(24),
            output.samples.toShortArray(),
        )
    }
}
