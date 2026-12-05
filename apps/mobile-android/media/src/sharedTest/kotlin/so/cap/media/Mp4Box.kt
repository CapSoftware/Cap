package so.cap.media

import java.nio.ByteBuffer

internal class Mp4Box(val type: String, val body: ByteArray) {
    val buffer: ByteBuffer
        get() = ByteBuffer.wrap(body)

    fun children(skip: Int = 0): List<Mp4Box> = parse(body.copyOfRange(skip, body.size))

    fun child(type: String, skip: Int = 0): Mp4Box = children(skip).single { it.type == type }

    fun path(vararg types: String): Mp4Box = types.fold(this) { box, type -> box.child(type) }

    companion object {
        fun parse(data: ByteArray): List<Mp4Box> {
            val boxes = ArrayList<Mp4Box>()
            val buffer = ByteBuffer.wrap(data)
            while (buffer.remaining() >= 8) {
                val size = buffer.int
                val type = ByteArray(4).also(buffer::get).toString(Charsets.US_ASCII)
                val body = ByteArray(size - 8).also(buffer::get)
                boxes += Mp4Box(type, body)
            }
            check(!buffer.hasRemaining())
            return boxes
        }
    }
}

internal class Fragment(data: ByteArray) {
    class Sample(val duration: Long, val size: Int, val sync: Boolean)

    private val top = Mp4Box.parse(data)
    private val traf = top[0].child("traf")
    private val header = traf.child("tfhd").buffer
    private val headerFlags = header.int
    private val defaultDuration: Long
    private val defaultFlags: Int

    val boxes = top.map { it.type }
    val sequence = top[0].child("mfhd").buffer.getInt(4)
    val baseTime = traf.child("tfdt").buffer.getLong(4)
    val payload = top[1].body
    val moofSize = data.size - payload.size - 8
    val layout: Int
    val dataOffset: Int
    val samples: List<Sample>

    init {
        check(header.int == 1)
        defaultDuration = if (headerFlags and 0x8 != 0) header.int.toLong() else 0
        defaultFlags = header.int
        val run = traf.child("trun").buffer
        layout = run.int
        val count = run.int
        dataOffset = run.int
        val first = if (layout and 0x4 != 0) run.int else null
        samples =
            List(count) { index ->
                val duration =
                    if (layout and 0x100 != 0) run.int.toLong() and 0xFFFFFFFFL else defaultDuration
                val size = run.int
                val flags =
                    when {
                        layout and 0x400 != 0 -> run.int
                        index == 0 && first != null -> first
                        else -> defaultFlags
                    }
                Sample(duration, size, flags and 0x10000 == 0)
            }
        check(!run.hasRemaining() && !header.hasRemaining())
    }
}
