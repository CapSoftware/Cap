package so.cap.mobile.features.studio

import android.content.Context
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.io.Closeable
import java.io.File
import java.nio.ByteBuffer
import java.security.MessageDigest
import java.util.concurrent.CancellationException
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.isActive
import so.cap.kit.CameraTimes
import so.cap.kit.CapJson
import so.cap.kit.CaptionStyle
import so.cap.kit.CaptionTrack
import so.cap.kit.CopiedSamples
import so.cap.kit.DrawnPictures
import so.cap.kit.EditTimeline
import so.cap.kit.ExportFrame
import so.cap.kit.ExportPart
import so.cap.kit.ExportPlan
import so.cap.kit.Hiding
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.fillsWithRecording
import so.cap.kit.leavesPictureAlone
import so.cap.media.H264
import so.cap.media.VideoFormat
import so.cap.mobile.R

sealed interface StudioExportResult {
    data class Done(val file: File) : StudioExportResult

    data class Failed(val message: Int) : StudioExportResult
}

/** An export that is under way. [cancel] stops it and takes its file away before it returns. */
class StudioExport internal constructor(private val run: ExportRun) {
    fun cancel() = run.cancel()
}

fun startStudioExport(
    context: Context,
    project: StudioProject,
    screen: File,
    camera: File?,
    quality: ExportQuality,
    motionBlur: Boolean,
    captions: CaptionTrack?,
    out: File,
    scope: CoroutineScope,
    onProgress: (Float) -> Unit,
    onFinished: (StudioExportResult) -> Unit,
): StudioExport {
    val main = Handler(Looper.getMainLooper())
    val run =
        ExportRun(
            context.applicationContext,
            ExportSources(project, screen, camera.takeIf { project.showsCamera }),
            quality,
            motionBlur,
            captions?.takeIf { it.pages.isNotEmpty() },
            ExportFile(out),
        )
    fun report(block: () -> Unit) {
        main.post { if (!run.cancelled && scope.isActive) block() }
    }
    run.start(
        onProgress = { report { onProgress(it) } },
        onFinished = { failure ->
            report {
                onFinished(
                    if (failure == null) StudioExportResult.Done(out)
                    else StudioExportResult.Failed(failure)
                )
            }
        },
    )
    return StudioExport(run)
}

internal class ExportSources(val project: StudioProject, val screen: File, val camera: File?)

/**
 * One export, on its own threads: pictures here, sound beside it, and each codec on its own. It
 * does the least that gives the same video: copies the recording when nothing is drawn on it, draws
 * only from a cut, a zoom or something hidden to the next group when the recording fills the
 * picture, and otherwise draws every picture once.
 */
internal class ExportRun(
    private val context: Context,
    private val sources: ExportSources,
    private val quality: ExportQuality,
    private val motionBlur: Boolean,
    private val captions: CaptionTrack?,
    private val file: ExportFile,
) {
    private val project = sources.project
    private val timeline = project.timeline
    private val screen by lazy { VideoTrack.of(sources.screen) }
    private val plan by lazy { ExportPlan(timeline, screen.samples) }
    private val threads = AtomicReference<List<Thread>>(emptyList())
    private var progress: (Float) -> Unit = {}
    private var reported = 0L

    /** How much there is to do and how much is done, in samples copied. */
    private var work = 1
        set(value) {
            field = value
            done = 0
        }

    private var done = 0

    /** Stands for everything that decides what the file looks like. */
    private val key by lazy {
        val parts =
            listOf(
                CapJson.json.encodeToString(project.copy(title = "", createdAt = 0)),
                quality.name,
                (motionBlur && project.zoomSegments.isNotEmpty()).toString(),
                captions?.pages.toString(),
                sources.screen.lastModified().toString(),
                context.packageManager
                    .getPackageInfo(context.packageName, 0)
                    .lastUpdateTime
                    .toString(),
            )
        MessageDigest.getInstance("SHA-256")
            .digest(parts.joinToString("\n").toByteArray())
            .toHexString()
    }

    @Volatile
    var cancelled = false
        private set

    fun start(onProgress: (Float) -> Unit, onFinished: (failure: Int?) -> Unit) {
        progress = onProgress
        val worker =
            thread(start = false, name = "export", priority = Thread.NORM_PRIORITY) {
                val failure =
                    try {
                        export()
                        null
                    } catch (error: Exception) {
                        file.discard()
                        if (!cancelled) Log.w(TAG, "Studio export failed", error)
                        if (error is EncoderFailed) R.string.export_failed_encoder
                        else R.string.export_failed
                    }
                onFinished(failure)
            }
        threads.updateAndGet { it + worker }
        worker.start()
    }

    fun cancel() {
        cancelled = true
        file.cancel()
        threads.get().forEach { it.interrupt() }
    }

    private fun checkRunning() {
        if (cancelled || Thread.interrupted()) throw CancellationException()
    }

    private fun did(steps: Int) {
        done += steps
        report(done / work.toFloat())
    }

    private fun report(fraction: Float) {
        val now = System.nanoTime()
        if (now - reported < REPORT_NS) return
        reported = now
        progress(fraction.coerceIn(0f, 1f))
    }

    private fun export() {
        if (file.holds(key) || copyWhole()) return
        var software = Software()
        var copying = canCopy()
        while (true) {
            try {
                write { out ->
                    copying = copying && copy(out)
                    if (!copying) draw(software, out)
                }
                return
            } catch (error: DecoderFailed) {
                if (cancelled || software.decoder) throw error
                Log.w(TAG, "Decoding failed; trying again another way", error)
                if (copying) copying = false else software = software.copy(decoder = true)
            } catch (error: EncoderFailed) {
                if (cancelled || software.encoder) throw error
                Log.w(TAG, "Encoding failed; trying again another way", error)
                if (copying) copying = false else software = software.copy(encoder = true)
            }
        }
    }

    private data class Software(val decoder: Boolean = false, val encoder: Boolean = false)

    /** Runs [pictures] with the sound beside it, and keeps the file only when both are whole. */
    private fun write(pictures: (Mp4Output) -> Unit) {
        val out = file.open()
        val failure = AtomicReference<Exception>()
        val pictureThread = Thread.currentThread()
        val sound =
            thread(start = false, name = "export-sound") {
                try {
                    writeSound(context, sources.screen, timeline, out)
                } catch (error: Exception) {
                    failure.set(error)
                    pictureThread.interrupt()
                }
            }
        threads.updateAndGet { it + sound }
        sound.start()
        try {
            pictures(out)
            out.endPictures(plan.durationUs)
            sound.join()
            failure.get()?.let { throw it }
            out.close()
            file.finish(key)
        } catch (error: Exception) {
            Thread.interrupted()
            out.abandon()
            sound.interrupt()
            sound.join()
            throw failure.get()?.takeIf { !cancelled } ?: error
        } finally {
            threads.updateAndGet { it - sound }
        }
    }

    /** Nothing is drawn or cut, so the export is the recording. */
    private fun copyWhole(): Boolean {
        if (!timeline.playsSame(EditTimeline(timeline.sourceDuration))) return false
        val format = TrackReader.open(sources.screen, VideoTrack.VIDEO)?.use { it.format }
        return format != null &&
            project.leavesPictureAlone &&
            keeps(format) &&
            file.copy(sources.screen, key) {
                checkRunning()
                report(it)
            }
    }

    private fun canCopy(): Boolean = keeps(screen.format) && screen.inOrder && plan.copiesPlayWell()

    /** Whether recorded pictures can go into the export as they are. */
    private fun keeps(format: MediaFormat): Boolean =
        captions == null &&
            project.fillsWithRecording &&
            min(
                format.getInteger(MediaFormat.KEY_WIDTH),
                format.getInteger(MediaFormat.KEY_HEIGHT),
            ) <= quality.shortEdge &&
            format.getString(MediaFormat.KEY_MIME) == MediaFormat.MIMETYPE_VIDEO_AVC

    /**
     * Copies the recording's own samples and draws only what differs, and what a cut or a drawn
     * picture leaves without a sync sample. All of it has to share one set of parameters, so this
     * gives up if the encoder makes others.
     */
    private fun copy(out: Mp4Output): Boolean {
        val hidden = project.hidden.onWholeFrames(screen.samples)
        val parts =
            plan.parts(project.zoomSegments) { shot ->
                val time = screen.samples.times[shot.screen] / 1_000_000.0
                ExportScene.zooms(project.zoomSegments, shot) ||
                    Hiding.covers(hidden, time, time).isNotEmpty()
            }
        val shots = parts.filterIsInstance<DrawnPictures>().flatMap { it.frames }
        val copied = parts.filterIsInstance<CopiedSamples>().sumOf { it.end - it.first }
        if (copied == 0) return false
        work = shots.size * DRAWING + copied
        if (shots.isEmpty()) {
            out.startPictures(screen.format)
            copy(parts, out) {}
            return true
        }
        if (screen.turned != 0) return false
        ExportCanvas().use { canvas ->
            val format = recorderFormat(canvas) ?: return false
            out.startPictures(screen.format)
            val matching = Matching(parameters(screen.format), out)
            Drawing(canvas, null, shots, Software(), screen.width, screen.height).use { drawing ->
                copy(parts, out) { drawing.draw(it, format, matching) }
            }
        }
        return true
    }

    private fun copy(
        parts: List<ExportPart>,
        out: Mp4Output,
        draw: (List<ExportFrame>) -> Unit,
    ) {
        val buffer =
            ByteBuffer.allocateDirect(max(screen.largestSample, screen.width * screen.height))
        screen.reader().use { reader ->
            for (part in parts) {
                when (part) {
                    is DrawnPictures -> draw(part.frames)
                    is CopiedSamples -> {
                        val from = screen.samples.times[part.first]
                        if (reader.timeUs != from) reader.seek(from)
                        while (!reader.ended && reader.timeUs < from) reader.advance()
                        repeat(part.end - part.first) {
                            checkRunning()
                            buffer.clear()
                            buffer.limit(reader.read(buffer).coerceAtLeast(0))
                            out.picture(buffer, part.outputUs(reader.timeUs), reader.isSync)
                            reader.advance()
                            did(1)
                        }
                    }
                }
            }
        }
    }

    /** The settings that give the recording's own parameters on this phone, if any still do. */
    private fun recorderFormat(canvas: ExportCanvas): PictureFormat? =
        recordedFormats(screen).firstOrNull { format ->
            try {
                PictureEncoder(format, false, Matching(parameters(screen.format), null)).use {
                    encoder ->
                    canvas.attach(encoder.input, screen.width, screen.height)
                    canvas.begin()
                    canvas.show(0)
                    encoder.finish()
                    canvas.detach()
                }
                true
            } catch (error: EncoderFailed) {
                if (cancelled) throw error
                Log.i(
                    TAG,
                    "Can't continue the recording at ${format.rate}: ${error.cause?.message}",
                )
                false
            }
        }

    /** Hands pictures on to [out] if they can be decoded with what the recording says. */
    private class Matching(private val recorded: List<ByteArray>, private val out: Mp4Output?) :
        EncodedPictures {
        override fun started(format: MediaFormat) {
            val made = parameters(format)
            check(
                made.size == recorded.size &&
                    made.indices.all { made[it].contentEquals(recorded[it]) }
            ) {
                "The encoder's parameters differ from the recording's"
            }
        }

        override fun encoded(data: ByteBuffer, info: MediaCodec.BufferInfo) {
            out?.picture(data, info.presentationTimeUs, info.isSync)
        }
    }

    private fun draw(software: Software, out: Mp4Output) {
        val (width, height) =
            StudioLayout.exportSize(
                StudioLayout.baseSize(project),
                quality.longEdge,
                quality.shortEdge,
            )
        val camera = sources.camera?.let(VideoTrack::of)
        val shots = plan.frames(camera?.let(::cameraTimes), project.zoomSegments, cues())
        val rate =
            (shots.size * 1_000_000.0 / plan.durationUs.coerceAtLeast(1)).roundToInt().let {
                if (it > 45) 60 else 30
            }
        val sink =
            object : EncodedPictures {
                override fun started(format: MediaFormat) = out.startPictures(format)

                override fun encoded(data: ByteBuffer, info: MediaCodec.BufferInfo) =
                    out.picture(data, info.presentationTimeUs, info.isSync)
            }
        val format = PictureFormat(width, height, drawnBitrate(width, height, rate), rate)
        work = shots.size * DRAWING
        ExportCanvas().use { canvas ->
            Drawing(canvas, camera, shots, software, width, height).use {
                it.draw(shots, format, sink)
            }
        }
    }

    /** Draws [shots] a stretch at a time, each compressed on its own. */
    private inner class Drawing(
        private val canvas: ExportCanvas,
        private val camera: VideoTrack?,
        shots: List<ExportFrame>,
        private val software: Software,
        private val width: Int,
        private val height: Int,
    ) : Closeable {
        private val screenTexture = canvas.externalTexture()
        private val cameraTexture = canvas.externalTexture()
        private val scene =
            ExportScene(
                context,
                canvas,
                project,
                width,
                height,
                motionBlur && project.zoomSegments.isNotEmpty(),
                captions,
                listOfNotNull(HiddenPictures.of(project, screen.samples)),
            )
        private val screenDecoder =
            PictureDecoder(
                context,
                screen,
                shots.map { it.screen },
                screenTexture,
                software.decoder,
            )
        private val cameraDecoder =
            try {
                val faces = shots.mapNotNull { it.camera }
                camera
                    ?.takeIf { faces.isNotEmpty() }
                    ?.let { PictureDecoder(context, it, faces, cameraTexture, software.decoder) }
            } catch (error: DecoderFailed) {
                screenDecoder.close()
                throw error
            }

        fun draw(shots: List<ExportFrame>, format: PictureFormat, sink: EncodedPictures) =
            PictureEncoder(format, software.encoder, sink).use { encoder ->
                canvas.attach(encoder.input, width, height)
                for (shot in shots) {
                    checkRunning()
                    encoder.check()
                    screenDecoder.show(shot.screen)
                    val face =
                        shot.camera?.let { sample ->
                            cameraDecoder?.show(sample)
                            cameraDecoder?.picture(cameraTexture, checkNotNull(camera))
                        }
                    scene.draw(shot, screenDecoder.picture(screenTexture, screen), face)
                    canvas.show(shot.outputUs)
                    did(DRAWING)
                }
                encoder.finish()
                canvas.detach()
            }

        override fun close() {
            scene.release()
            screenDecoder.close()
            cameraDecoder?.close()
        }
    }

    private fun cameraTimes(camera: VideoTrack) =
        CameraTimes(
            camera.samples,
            project.recording.cameraOffset,
            project.recording.cameraDuration,
        )

    /** When the words on screen change. */
    private fun cues(): List<Double> =
        captions
            ?.pages
            ?.flatMap { page ->
                val words =
                    if (project.captions.style == CaptionStyle.MINIMAL) emptyList()
                    else page.words.map { it.start }
                words + page.start + page.end
            }
            ?.distinct()
            .orEmpty()

    private companion object {
        const val TAG = "StudioExporter"
        const val REPORT_NS = 100_000_000L

        /** Drawing a picture takes about as long as copying this many. */
        const val DRAWING = 50
    }
}

private fun PictureDecoder.picture(texture: Int, track: VideoTrack) =
    Picture(texture, track.width, track.height, external = true, matrix = fromTop(matrix))

private fun parameters(format: MediaFormat): List<ByteArray> =
    listOf("csd-0", "csd-1").flatMap { key ->
        format.getByteBuffer(key)?.let { H264.units(it.duplicate().apply { rewind() }) }.orEmpty()
    }

/** What an export that has to be drawn asks its encoder for. */
internal fun drawnBitrate(width: Int, height: Int, rate: Int = 30): Int =
    (width * height * rate * 0.14).toInt()

/** The recorder's own settings, now and before, at the frame rates it asks for, likelier first. */
private fun recordedFormats(screen: VideoTrack): List<PictureFormat> {
    val seconds = (screen.samples.times.last() - screen.samples.times.first()) / 1_000_000.0
    val rates = if (screen.samples.size > 45 * seconds) listOf(60, 30) else listOf(30, 60)
    return rates.flatMap { rate ->
        PictureFormat.Recorder.entries.map { recorder ->
            PictureFormat(
                screen.width,
                screen.height,
                VideoFormat.studioBitrate(screen.width, screen.height, rate),
                rate,
                recorder,
            )
        }
    }
}
