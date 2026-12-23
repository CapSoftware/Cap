package so.cap.mobile.features.studio

import java.nio.ByteBuffer
import java.nio.channels.FileChannel

private class Box(val type: Int, val start: Long, val size: Long) {
    val end: Long
        get() = start + size
}

/**
 * Copies an MP4 byte for byte, except that its index moves to the front so it can be played while
 * it downloads. Returns false, before writing anything, for a file it can't do that with.
 */
internal fun copyIndexFirst(from: FileChannel, to: FileChannel, each: (Float) -> Unit): Boolean {
    val boxes = boxes(from) ?: return false
    val index = boxes.singleOrNull { it.type == MOOV } ?: return false
    if (boxes.first().type != FTYP || boxes.any { it.type == MOOF } || index.size > LARGEST_INDEX)
        return false
    val data = boxes.drop(1).filter { it.type != MOOV && it.type != FREE && it.type != SKIP }
    val moves = ArrayList<Pair<Box, Long>>()
    var end = boxes.first().size + index.size
    for (box in data) {
        moves += box to end - box.start
        end += box.size
    }
    val moved = read(from, index.start, index.size.toInt()) ?: return false
    if (!moveChunks(moved, 0, moved.limit()) { at -> moves.find { at in it.first }?.second })
        return false
    copy(from, boxes.first(), to) {}
    while (moved.hasRemaining()) to.write(moved)
    for (box in data) copy(from, box, to) { each(it / end.toFloat()) }
    return true
}

private operator fun Box.contains(at: Long) = at in start until end

private fun boxes(file: FileChannel): List<Box>? {
    val boxes = ArrayList<Box>()
    var at = 0L
    while (at < file.size()) {
        val header = read(file, at, minOf(16, file.size() - at).toInt()) ?: return null
        if (header.limit() < 8) return null
        val size =
            when (val short = header.getInt(0).toUInt().toLong()) {
                0L -> file.size() - at
                1L -> if (header.limit() < 16) return null else header.getLong(8)
                else -> short
            }
        if (size < 8 || size > file.size() - at) return null
        boxes += Box(header.getInt(4), at, size)
        at += size
    }
    return boxes.takeIf { it.isNotEmpty() }
}

private fun read(file: FileChannel, at: Long, size: Int): ByteBuffer? {
    val buffer = ByteBuffer.allocate(size)
    while (buffer.hasRemaining()) if (file.read(buffer, at + buffer.position()) < 0) return null
    buffer.flip()
    return buffer
}

/** Corrects where every chunk is. [move] says how far the data at a place went. */
private fun moveChunks(index: ByteBuffer, from: Int, to: Int, move: (Long) -> Long?): Boolean {
    var at = from
    while (at + 8 <= to) {
        val size = index.getInt(at)
        if (size < 8 || size > to - at) return false
        when (index.getInt(at + 4)) {
            MOOV,
            TRAK,
            MDIA,
            MINF,
            STBL -> if (!moveChunks(index, at + 8, at + size, move)) return false
            STCO ->
                for (entry in 0 until index.getInt(at + 12)) {
                    val place = at + 16 + entry * 4
                    val chunk = index.getInt(place).toUInt().toLong()
                    val next = chunk + (move(chunk) ?: return false)
                    if (next > UInt.MAX_VALUE.toLong()) return false
                    index.putInt(place, next.toInt())
                }
            CO64 ->
                for (entry in 0 until index.getInt(at + 12)) {
                    val place = at + 16 + entry * 8
                    val chunk = index.getLong(place)
                    index.putLong(place, chunk + (move(chunk) ?: return false))
                }
        }
        at += size
    }
    return at == to
}

private fun copy(from: FileChannel, box: Box, to: FileChannel, each: (Long) -> Unit) {
    var at = box.start
    while (at < box.end) {
        at += from.transferTo(at, minOf(PIECE, box.end - at), to)
        each(at)
    }
}

private fun type(name: String) = name.fold(0) { sum, letter -> (sum shl 8) or letter.code }

private val FTYP = type("ftyp")
private val MOOV = type("moov")
private val MOOF = type("moof")
private val FREE = type("free")
private val SKIP = type("skip")
private val TRAK = type("trak")
private val MDIA = type("mdia")
private val MINF = type("minf")
private val STBL = type("stbl")
private val STCO = type("stco")
private val CO64 = type("co64")
private const val PIECE = 4L shl 20
private const val LARGEST_INDEX = 64L shl 20
