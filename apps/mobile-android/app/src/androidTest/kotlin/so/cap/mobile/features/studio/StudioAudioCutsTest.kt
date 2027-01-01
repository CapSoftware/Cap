package so.cap.mobile.features.studio

import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.decoder.DecoderInputBuffer
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.SampleConsumer
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@OptIn(UnstableApi::class)
@RunWith(AndroidJUnit4::class)
class StudioAudioCutsTest {
    private class Sink : SampleConsumer {
        val input = DecoderInputBuffer(DecoderInputBuffer.BUFFER_REPLACEMENT_MODE_DIRECT)
        val bytes = ByteArrayOutputStream()
        val times = mutableListOf<Long>()
        var blocked = false
        var available = true
        var ended = false

        override fun getInputBuffer() = input.takeIf { available }

        override fun queueInputBuffer(): Boolean {
            if (blocked) return false
            if (input.isEndOfStream) ended = true
            else {
                val data = checkNotNull(input.data)
                val chunk = ByteArray(data.remaining())
                data.get(chunk)
                bytes.write(chunk)
                times += input.timeUs
            }
            input.clear()
            return true
        }

        fun packet(first: Int, originUs: Long) {
            input.ensureSpaceForWrite(2048)
            checkNotNull(input.data).put(signal(first, 1024))
            input.flip()
            input.timeUs = first * 1_000_000L / 48_000 - originUs
        }
    }

    @Test
    fun equalPacketCountsDoNotProveTheRequestedContent() {
        val sink = Sink()
        val window = StudioPcmWindow(sink, 286333, 329000, 1289000)
        sink.available = false
        assertNull(window.getInputBuffer())
        sink.available = true
        for (packet in 14..60) {
            assertSame(sink.input, window.getInputBuffer())
            sink.packet(packet * 1024, 286333)
            if (packet == 15) {
                sink.blocked = true
                assertFalse(window.queueInputBuffer())
                assertSame(sink.input, window.getInputBuffer())
                sink.blocked = false
            }
            assertTrue(window.queueInputBuffer())
        }
        sink.input.addFlag(C.BUFFER_FLAG_END_OF_STREAM)
        assertTrue(window.queueInputBuffer())
        assertTrue(sink.ended)
        val result = sink.bytes.toByteArray()
        val wrong = signal(16384, 46080)
        assertEquals(wrong.size, result.size)
        assertFalse(result.contentEquals(wrong))
        assertArrayEquals(signal(15792, 46080), result)
        assertEquals(0L, sink.times.first())
        assertEquals(592 * 1_000_000L / 48_000, sink.times[1])
    }

    @Test
    fun missingHistoryOrEarlyEosCannotBeFilledWithSilence() {
        val cold = Sink()
        cold.packet(15360, 286333)
        val missingHistory = StudioPcmWindow(cold, 286333, 329000, 1289000)
        assertThrows(ExportException::class.java) { missingHistory.queueInputBuffer() }
        assertEquals(0, cold.bytes.size())
        val short = Sink()
        val incomplete = StudioPcmWindow(short, 0, 0, 960000)
        short.packet(0, 0)
        assertTrue(incomplete.queueInputBuffer())
        short.input.addFlag(C.BUFFER_FLAG_END_OF_STREAM)
        assertThrows(ExportException::class.java) { incomplete.queueInputBuffer() }
        assertFalse(short.ended)
    }

    @Test
    fun exactLateStartReachesTheVideoClockOnlyWithTheWholeNaturalPacket() {
        fun run(end: Double, duration: Double, lastPacket: Int, missing: Int, passes: Boolean) {
            val sink = Sink()
            val tail = StudioNaturalEnd.of(end, duration)
            val window = StudioPcmWindow(sink, 286333, 329000, 4011000, tail)
            for (i in 14..lastPacket) {
                sink.packet(i * 1024, 286333)
                if (i == lastPacket) checkNotNull(sink.input.data).limit(2048 - missing * 2)
                assertTrue(window.queueInputBuffer())
            }
            sink.input.addFlag(C.BUFFER_FLAG_END_OF_STREAM)
            if (passes) {
                assertTrue(window.queueInputBuffer())
                assertTrue(sink.ended)
                assertArrayEquals(signal(15792, 176720) + ByteArray(32), sink.bytes.toByteArray())
            } else {
                val failure =
                    assertThrows(ExportException::class.java) { window.queueInputBuffer() }
                assertEquals("Audio ended inside the requested edit", failure.cause?.message)
                assertFalse(sink.ended)
            }
        }
        run(4.010667, 4.010667, 187, 0, true)
        run(4.010666, 4.010667, 187, 0, false)
        run(4.010667, 4.010667, 186, 0, false)
        run(4.010667, 4.010667, 187, 1, false)
        run(4.010500, 4.010500, 187, 1, false)
    }

    @Test
    fun naturalEndStillRequiresHistoryAndContinuity() {
        val tail = checkNotNull(StudioNaturalEnd.of(4.010667, 4.010667))
        val cold = Sink()
        val missing = StudioPcmWindow(cold, 286333, 329000, 4011000, tail)
        cold.packet(15360, 286333)
        assertThrows(ExportException::class.java) { missing.queueInputBuffer() }
        val gap = Sink()
        val discontinuous = StudioPcmWindow(gap, 286333, 329000, 4011000, tail)
        gap.packet(14336, 286333)
        assertTrue(discontinuous.queueInputBuffer())
        gap.packet(16384, 286333)
        assertThrows(ExportException::class.java) { discontinuous.queueInputBuffer() }
    }

    private companion object {
        fun signal(first: Int, size: Int): ByteArray {
            val bytes = ByteBuffer.allocate(size * 2)
            repeat(size) { bytes.putShort((first + it).toShort()) }
            return bytes.array()
        }
    }
}
