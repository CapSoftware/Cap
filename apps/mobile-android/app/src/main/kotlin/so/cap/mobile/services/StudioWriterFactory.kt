package so.cap.mobile.services

import java.io.File
import so.cap.media.Segment
import so.cap.media.SegmentWriter
import so.cap.media.SegmentWriterException
import so.cap.media.TrackFileSink
import so.cap.media.VideoEndOfInput
import so.cap.media.VideoFormat

enum class StudioWriterTrack {
    SCREEN,
    CAMERA,
}

interface StudioWriterFactory {
    fun writer(
        track: StudioWriterTrack,
        file: File,
        video: VideoFormat,
        onFailure: (SegmentWriterException) -> Unit,
        videoEndOfInput: VideoEndOfInput = VideoEndOfInput.SIGNAL,
        onSegment: (Segment) -> Unit = {},
        onStart: (Long) -> Unit = {},
    ): SegmentWriter =
        SegmentWriter(
            TrackFileSink(file),
            video,
            audio = track == StudioWriterTrack.SCREEN,
            onSegment = onSegment,
            onFailure = onFailure,
            videoEndOfInput = videoEndOfInput,
            onStart = onStart,
        )

    companion object {
        val Default: StudioWriterFactory = object : StudioWriterFactory {}
    }
}
