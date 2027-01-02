package so.cap.media

import java.io.Closeable
import java.io.File
import java.io.FileOutputStream
import java.io.OutputStream

interface SegmentSink : Closeable {
    val sharesOneFile: Boolean

    fun write(segment: Segment, content: (OutputStream) -> Unit)
}

class SegmentFolder(private val directory: File) : SegmentSink {
    override val sharesOneFile = false

    override fun write(segment: Segment, content: (OutputStream) -> Unit) =
        FileOutputStream(File(directory, segment.fileName)).use(content)

    override fun close() = Unit
}

class TrackFileSink(file: File) : SegmentSink {
    private val out = FileOutputStream(file).also { it.write(TrackFile.opening()) }

    override val sharesOneFile = true

    override fun write(segment: Segment, content: (OutputStream) -> Unit) = content(out)

    override fun close() = out.close()
}
