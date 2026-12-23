package so.cap.mobile.features.studio

import android.content.Context
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Handler
import android.os.Looper
import android.util.Log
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
import so.cap.kit.CopiedClip
import so.cap.kit.EditTimeline
import so.cap.kit.ExportFrame
import so.cap.kit.ExportPlan
import so.cap.kit.StudioLayout
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect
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

/** What an edit draws over the recording's own pixels, before they are placed and zoomed. */
private fun pictureEffects(project: StudioProject, screen: VideoTrack): List<PictureEffect> =
    listOfNotNull(HiddenPictures.of(project, screen.samples))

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
 * only up to the next group after a cut when it is only trimmed, and otherwise draws every picture
 * once.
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

    private fun report(fraction: Float) {
        val now = System.nanoTime()
        if (now - reported < REPORT_NS) return
        reported = now
        progress(fraction.coerceIn(0f, 1f))
    }

    private fun export() {
        if (file.holds(key) || copyWhole()) return
        var software = Software()
        while (true) {
            try {
                write { out -> if (!canCopy() || !copy(out)) draw(software, out) }
                return
            } catch (error: DecoderFailed) {
                if (cancelled || software.decoder) throw error
                Log.w(TAG, "Decoding failed; trying again in software", error)
                software = software.copy(decoder = true)
            } catch (error: EncoderFailed) {
                if (cancelled || software.encoder) throw error
                Log.w(TAG, "Encoding failed; trying again in software", error)
                software = software.copy(encoder = true)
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
            keeps(format) &&
            file.copy(sources.screen, key) {
                checkRunning()
                report(it)
            }
    }

    private fun canCopy(): Boolean = keeps(screen.format) && screen.inOrder && plan.copiesPlayWell()

    /** Whether the recorded pictures can go into the export as they are. */
    private fun keeps(format: MediaFormat): Boolean =
        captions == null &&
            project.leavesPictureAlone &&
            min(
                format.getInteger(MediaFormat.KEY_WIDTH),
                format.getInteger(MediaFormat.KEY_HEIGHT),
            ) <= quality.shortEdge &&
            format.getString(MediaFormat.KEY_MIME) == MediaFormat.MIMETYPE_VIDEO_AVC

    /**
     * Copies the recording's own samples and draws only what a cut leaves without a sync sample.
     * Both have to share one set of parameters, so this gives up if the encoder makes others.
     */
    private fun copy(out: Mp4Output): Boolean {
        val clips = plan.copies()
        val drawn = openings(clips) ?: return false
        val total = clips.sumOf { it.copied?.run { end - first } ?: 0 }.coerceAtLeast(1)
        out.startPictures(screen.format)
        val buffer =
            ByteBuffer.allocateDirect(max(screen.largestSample, screen.width * screen.height))
        var done = 0
        screen.reader().use { reader ->
            clips.forEachIndexed { index, clip ->
                for (sample in drawn[index]) {
                    out.picture(ByteBuffer.wrap(sample.data), sample.timeUs, sample.sync)
                }
                val copied = clip.copied ?: return@forEachIndexed
                val from = screen.samples.times[copied.first]
                if (reader.timeUs != from) reader.seek(from)
                while (!reader.ended && reader.timeUs < from) reader.advance()
                repeat(copied.end - copied.first) {
                    checkRunning()
                    buffer.clear()
                    buffer.limit(reader.read(buffer).coerceAtLeast(0))
                    out.picture(buffer, copied.outputUs(reader.timeUs), reader.isSync)
                    reader.advance()
                    report(++done / total.toFloat())
                }
            }
        }
        return true
    }

    private class Sample(val data: ByteArray, val timeUs: Long, val sync: Boolean)

    /** The pictures between each cut and the next sync sample, compressed as the recorder does. */
    private fun openings(clips: List<CopiedClip>): List<List<Sample>>? {
        if (clips.all { it.drawn.isEmpty() }) return clips.map { emptyList() }
        if (screen.turned != 0) return null
        return recordedFormats(screen).firstNotNullOfOrNull { openings(clips, it) }
    }

    private fun openings(
        clips: List<CopiedClip>,
        format: PictureFormat,
    ): List<List<Sample>>? {
        val wanted = clips.flatMap { it.drawn }.map { it.screen }
        val matching = Matching(parameters(screen.format))
        return try {
            ExportCanvas().use { canvas ->
                val texture = canvas.externalTexture()
                PictureDecoder(context, screen, wanted, texture, softwareOnly = false).use { decoder
                    ->
                    val whole =
                        StudioRect(
                            0.0,
                            0.0,
                            screen.width.toDouble(),
                            screen.height.toDouble(),
                        )
                    clips.map { clip ->
                        if (clip.drawn.isEmpty()) return@map emptyList()
                        val samples = mutableListOf<Sample>()
                        val sink =
                            object : EncodedPictures {
                                override fun started(format: MediaFormat) = matching.check(format)

                                override fun encoded(
                                    data: ByteBuffer,
                                    info: MediaCodec.BufferInfo,
                                ) {
                                    val bytes = ByteArray(data.remaining()).also(data::get)
                                    samples += Sample(bytes, info.presentationTimeUs, info.isSync)
                                }
                            }
                        PictureEncoder(format, softwareOnly = false, sink).use { encoder ->
                            canvas.attach(encoder.input, screen.width, screen.height)
                            for (shot in clip.drawn) {
                                checkRunning()
                                encoder.check()
                                decoder.show(shot.screen)
                                canvas.begin()
                                canvas.draw(decoder.picture(texture, screen), whole, opaque = true)
                                canvas.show(shot.outputUs)
                            }
                            encoder.finish()
                            canvas.detach()
                        }
                        samples
                    }
                }
            }
        } catch (error: DecoderFailed) {
            if (cancelled) throw error
            null
        } catch (error: EncoderFailed) {
            if (cancelled) throw error
            Log.i(
                TAG,
                "Could not continue the recording at ${format.rate}: ${error.cause?.message}",
            )
            null
        }
    }

    private class Matching(private val recorded: List<ByteArray>) {
        fun check(format: MediaFormat) {
            val made = parameters(format)
            check(
                made.size == recorded.size &&
                    made.indices.all { made[it].contentEquals(recorded[it]) }
            ) {
                "The encoder's parameters differ from the recording's"
            }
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
        ExportCanvas().use { canvas ->
            PictureEncoder(format, software.encoder, sink).use { encoder ->
                canvas.attach(encoder.input, width, height)
                drawShots(canvas, encoder, camera, shots, software, width, height)
                encoder.finish()
                canvas.detach()
            }
        }
    }

    private fun drawShots(
        canvas: ExportCanvas,
        encoder: PictureEncoder,
        camera: VideoTrack?,
        shots: List<ExportFrame>,
        software: Software,
        width: Int,
        height: Int,
    ) {
        val screenTexture = canvas.externalTexture()
        val cameraTexture = canvas.externalTexture()
        val cameraShots = shots.mapNotNull { it.camera }
        val screenShots = shots.map { it.screen }
        PictureDecoder(context, screen, screenShots, screenTexture, software.decoder).use {
            screenDecoder ->
            val cameraDecoder =
                camera
                    ?.takeIf { cameraShots.isNotEmpty() }
                    ?.let {
                        PictureDecoder(context, it, cameraShots, cameraTexture, software.decoder)
                    }
            try {
                val scene =
                    ExportScene(
                        context,
                        canvas,
                        project,
                        width,
                        height,
                        motionBlur && project.zoomSegments.isNotEmpty(),
                        captions,
                        pictureEffects(project, screen),
                    )
                shots.forEachIndexed { index, shot ->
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
                    report((index + 1) / shots.size.toFloat())
                }
                scene.release()
            } finally {
                cameraDecoder?.close()
            }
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
