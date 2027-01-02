package so.cap.mobile.services

import android.media.MediaMetadataRetriever
import java.io.File
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap
import so.cap.kit.EditRange
import so.cap.kit.InsetSpan
import so.cap.kit.StatusBars
import so.cap.kit.StudioProject
import so.cap.media.TrackFile
import so.cap.mobile.app.StudioProjects

sealed interface StudioAssembled {
    data class Saved(val project: StudioProject) : StudioAssembled

    data object Unfinished : StudioAssembled

    data object Lost : StudioAssembled
}

object StudioAssembly {
    private const val COLOR_SAMPLE_DELAY = 0.1

    const val MIN_DURATION = 0.5

    private val recording = ConcurrentHashMap.newKeySet<String>()

    fun recording(id: String) {
        recording += id
    }

    fun recorded(id: String) {
        recording -= id
    }

    @Synchronized
    fun assemble(projects: StudioProjects, id: String): StudioAssembled {
        projects.load(id)?.let {
            return StudioAssembled.Saved(it)
        }
        val draft = projects.draft(id) ?: return StudioAssembled.Lost
        val screen = projects.screen(id)
        val project =
            try {
                if (!TrackFile.hasVideo(screen)) return StudioAssembled.Lost
                val duration = TrackFile.finish(screen).videoSeconds
                if (duration < MIN_DURATION) return StudioAssembled.Lost
                val camera =
                    projects
                        .camera(id)
                        .takeIf { draft.recording.camera != null && TrackFile.hasVideo(it) }
                        ?.let(TrackFile::finish)
                val assembled =
                    draft.copy(
                        recording =
                            draft.recording.copy(
                                duration = duration,
                                cap = draft.recording.cap.within(duration),
                                insets = withBarColors(draft, screen),
                                camera = draft.recording.camera.takeIf { camera != null },
                                cameraOffset =
                                    if (camera != null) draft.recording.cameraOffset else 0.0,
                                cameraDuration = camera?.videoSeconds,
                            ),
                        clips = listOf(EditRange(0.0, duration)),
                    )
                projects.save(assembled)
                assembled
            } catch (_: IOException) {
                return StudioAssembled.Unfinished
            }
        projects.finished(id)
        return StudioAssembled.Saved(project)
    }

    internal fun withBarColors(draft: StudioProject, screen: File): List<InsetSpan> {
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
                        MediaMetadataRetriever.OPTION_CLOSEST,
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
            .filter { it !in recording }
            .map { id ->
                assemble(projects, id).also { if (it == StudioAssembled.Lost) projects.delete(id) }
            }
            .filterIsInstance<StudioAssembled.Saved>()
            .maxByOrNull { it.project.createdAt }
            ?.project
}
