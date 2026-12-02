package so.cap.mobile.services

import android.media.MediaMetadataRetriever
import java.io.File
import java.io.IOException
import so.cap.kit.InsetSpan
import so.cap.kit.StatusBars
import so.cap.kit.StudioProject
import so.cap.media.SegmentTrack
import so.cap.media.TrackFiles
import so.cap.mobile.app.StudioProjects

sealed interface StudioAssembled {
    data class Saved(val project: StudioProject) : StudioAssembled

    data object Unfinished : StudioAssembled

    data object Lost : StudioAssembled
}

object StudioAssembly {
    private const val COLOR_SAMPLE_DELAY = 0.1

    @Synchronized
    fun assemble(projects: StudioProjects, id: String): StudioAssembled {
        projects.load(id)?.let {
            return StudioAssembled.Saved(it)
        }
        val draft = projects.draft(id) ?: return StudioAssembled.Lost
        val directory = projects.directory(id)
        val video = File(directory, "screen-video.mp4")
        val audio = File(directory, "screen-audio.mp4")
        val cameraVideo = File(directory, "camera-video.mp4")
        val project =
            try {
                val screenSegments = projects.screenSegments(id)
                if (!TrackFiles.join(screenSegments, SegmentTrack.VIDEO, video)) {
                    return StudioAssembled.Lost
                }
                val hasAudio = TrackFiles.join(screenSegments, SegmentTrack.AUDIO, audio)
                TrackFiles.mux(listOfNotNull(video, audio.takeIf { hasAudio }), projects.screen(id))
                val hasCamera =
                    draft.recording.camera != null &&
                        TrackFiles.join(
                            projects.cameraSegments(id),
                            SegmentTrack.VIDEO,
                            cameraVideo,
                        )
                if (hasCamera) TrackFiles.mux(listOf(cameraVideo), projects.camera(id))
                val recording =
                    draft.recording.copy(insets = withBarColors(draft, projects.screen(id)))
                val assembled =
                    if (hasCamera) draft.copy(recording = recording)
                    else draft.copy(recording = recording.copy(camera = null, cameraOffset = 0.0))
                projects.save(assembled)
                assembled
            } catch (_: IOException) {
                return StudioAssembled.Unfinished
            } catch (_: IllegalStateException) {
                return StudioAssembled.Unfinished
            } catch (_: IllegalArgumentException) {
                return StudioAssembled.Unfinished
            } finally {
                listOf(video, audio, cameraVideo).forEach { it.delete() }
            }
        projects.finished(id)
        return StudioAssembled.Saved(project)
    }

    private fun withBarColors(draft: StudioProject, screen: File): List<InsetSpan> {
        val spans = draft.recording.insets
        if (spans.isEmpty()) return spans
        val retriever = MediaMetadataRetriever()
        return try {
            retriever.setDataSource(screen.path)
            spans.map { span ->
                val bar = StatusBars.geometry(span.insets, draft.recording.screen)?.bar
                val frame =
                    retriever.getFrameAtTime(
                        ((span.start + COLOR_SAMPLE_DELAY) * 1_000_000).toLong(),
                        MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                    )
                val color =
                    if (bar == null || frame == null) null
                    else ScreenInsetsProbe.barColor(frame, bar)
                frame?.recycle()
                span.copy(barColor = color)
            }
        } catch (_: RuntimeException) {
            spans
        } finally {
            retriever.release()
        }
    }

    @Synchronized
    fun finishUnfinished(projects: StudioProjects): StudioProject? =
        projects
            .unfinished()
            .map { id ->
                assemble(projects, id).also { if (it == StudioAssembled.Lost) projects.delete(id) }
            }
            .filterIsInstance<StudioAssembled.Saved>()
            .maxByOrNull { it.project.createdAt }
            ?.project
}
