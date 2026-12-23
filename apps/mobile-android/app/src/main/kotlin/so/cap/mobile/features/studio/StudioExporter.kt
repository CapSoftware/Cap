package so.cap.mobile.features.studio

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import android.hardware.HardwareBuffer
import android.media.ImageReader
import android.media.ImageWriter
import android.media.MediaCodecInfo
import android.media.MediaMetadataRetriever
import android.media.metrics.LogSessionId
import android.opengl.GLES20
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Surface
import androidx.annotation.OptIn
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Canvas
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.OverlaySettings
import androidx.media3.common.VideoCompositorSettings
import androidx.media3.common.VideoFrameProcessingException
import androidx.media3.common.util.GlProgram
import androidx.media3.common.util.GlUtil
import androidx.media3.common.util.Size as MediaSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.BaseGlShaderProgram
import androidx.media3.effect.BitmapOverlay
import androidx.media3.effect.Crop
import androidx.media3.effect.GlEffect
import androidx.media3.effect.MatrixTransformation
import androidx.media3.effect.OverlayEffect
import androidx.media3.effect.Presentation
import androidx.media3.effect.ScaleAndRotateTransformation
import androidx.media3.effect.StaticOverlaySettings
import androidx.media3.effect.TextureOverlay
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.transformer.Codec
import androidx.media3.transformer.Composition
import androidx.media3.transformer.DefaultDecoderFactory
import androidx.media3.transformer.DefaultEncoderFactory
import androidx.media3.transformer.DefaultMuxer
import androidx.media3.transformer.EditedMediaItem
import androidx.media3.transformer.EditedMediaItemSequence
import androidx.media3.transformer.Effects
import androidx.media3.transformer.EncoderUtil
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.ExportResult
import androidx.media3.transformer.ProgressHolder
import androidx.media3.transformer.Transformer
import com.google.common.collect.ImmutableList
import java.io.File
import java.io.IOException
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.roundToLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import so.cap.kit.BackgroundSource
import so.cap.kit.CameraShape
import so.cap.kit.CaptionTrack
import so.cap.kit.DeviceFrames
import so.cap.kit.InsetSpan
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.StatusBars
import so.cap.kit.StudioFrame
import so.cap.kit.StudioLayout
import so.cap.kit.StudioMotion
import so.cap.kit.StudioProject
import so.cap.kit.StudioRect
import so.cap.kit.StudioSize
import so.cap.mobile.R
import so.cap.mobile.features.edit.CAMERA_HOLD_MILLIS
import so.cap.mobile.features.edit.CameraSequencePiece
import so.cap.mobile.features.edit.cameraCovers
import so.cap.mobile.features.edit.cameraSequencePieces

fun interface StudioExportHandle {
    fun cancel()
}

sealed interface StudioExportResult {
    data class Done(val file: File) : StudioExportResult

    data class Failed(val message: Int) : StudioExportResult
}

@OptIn(UnstableApi::class)
class StudioExport
internal constructor(
    private val transformer: () -> Transformer,
    private val polling: kotlinx.coroutines.Job,
    private val hold: CameraHold?,
) : StudioExportHandle {
    override fun cancel() {
        polling.cancel()
        transformer().cancel()
        hold?.release()
    }
}

@OptIn(UnstableApi::class)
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
    val (width, height) =
        StudioLayout.exportSize(StudioLayout.baseSize(project), quality.longEdge, quality.shortEdge)
    val output = StudioSize(width.toDouble(), height.toDouble())
    val frame = StudioLayout.frame(project, output)
    val cameraRect = frame.camera.takeIf { camera != null && project.showsCamera }
    val captionTiming =
        captions
            ?.takeIf { it.pages.isNotEmpty() }
            ?.let {
                CaptionTiming(it, project, composited = cameraRect != null)
            }
    val hold =
        camera
            ?.takeIf { cameraRect != null }
            ?.let { CameraHold.of(it, out.absoluteFile.parentFile) }
    val holdMs = if (hold != null) CAMERA_HOLD_MILLIS else 0L
    fun freshComposition(): Composition {
        val sequences =
            mutableListOf(
                screenSequence(
                    context,
                    project,
                    screen,
                    output,
                    frame,
                    cameraRect != null,
                    motionBlur && project.zoomSegments.isNotEmpty(),
                    holdMs,
                )
            )
        if (cameraRect != null && camera != null)
            sequences += cameraSequence(project, camera, cameraRect, hold)
        return Composition.Builder(sequences)
            .apply {
                if (sequences.size > 1) {
                    setVideoCompositorSettings(CameraPlacement(project, output, cameraRect, holdMs))
                }
                if (captions != null && captionTiming != null) {
                    setEffects(
                        Effects(
                            emptyList(),
                            listOf(
                                captionTiming,
                                OverlayEffect(
                                    listOf<TextureOverlay>(
                                        CaptionOverlay(
                                            captions,
                                            project.captions.style,
                                            width,
                                            height,
                                            StudioLayout.captionLift(project, output),
                                        )
                                    )
                                ),
                            ),
                        )
                    )
                }
            }
            .build()
    }
    out.delete()
    lateinit var polling: kotlinx.coroutines.Job
    lateinit var activeTransformer: Transformer
    var finished = false
    val editFrames =
        studioAudioFrames(project.clips, project.recording.duration, cameraRect != null)

    fun transformer(preferSoftwareDecoders: Boolean): Transformer {
        val audio = editFrames?.let { StudioAudioEnd(context, it) }
        val muxer = DefaultMuxer.Factory()
        if (captionTiming != null) muxer.setVideoDurationUs(captionTiming.durationUs)
        return Transformer.Builder(context)
            .setVideoMimeType(MimeTypes.VIDEO_H264)
            .setAudioMimeType(MimeTypes.AUDIO_AAC)
            .setPortraitEncodingEnabled(true)
            .setMuxerFactory(audio?.muxer(muxer) ?: muxer)
            .setAssetLoaderFactory(
                studioAssetLoaders(
                    context,
                    decoderFactory(context, preferSoftwareDecoders),
                    screen,
                    audio,
                )
            )
            .setEncoderFactory(
                StudioEncoderFactory(
                    DefaultEncoderFactory.Builder(context)
                        .setVideoEncoderSelector(::hardwareFirst)
                        .setEnableFallback(true)
                        .build(),
                    audio,
                )
            )
            .addListener(
                object : Transformer.Listener {
                    override fun onCompleted(composition: Composition, exportResult: ExportResult) {
                        if (finished) return
                        finished = true
                        polling.cancel()
                        hold?.release()
                        onFinished(StudioExportResult.Done(out))
                    }

                    override fun onError(
                        composition: Composition,
                        exportResult: ExportResult,
                        exportException: ExportException,
                    ) {
                        if (finished) return
                        out.delete()
                        if (!preferSoftwareDecoders && isDecoderFailure(exportException)) {
                            Log.w(
                                TAG,
                                "Studio export decoder failed; retrying with software decoders",
                                exportException,
                            )
                            val retry = transformer(true)
                            activeTransformer = retry
                            retry.start(freshComposition(), out.path)
                            return
                        }
                        Log.w(TAG, "Studio export failed", exportException)
                        finished = true
                        polling.cancel()
                        hold?.release()
                        onFinished(StudioExportResult.Failed(exportMessage(exportException)))
                    }
                }
            )
            .build()
    }

    val initial = transformer(false)
    activeTransformer = initial
    initial.start(freshComposition(), out.path)
    polling = scope.launch {
        val holder = ProgressHolder()
        while (isActive) {
            if (activeTransformer.getProgress(holder) == Transformer.PROGRESS_STATE_AVAILABLE) {
                onProgress(holder.progress / 100f)
            }
            delay(PROGRESS_MILLIS)
        }
    }
    return StudioExport({ activeTransformer }, polling, hold)
}

@OptIn(UnstableApi::class)
private fun decoderFactory(context: Context, preferSoftware: Boolean): Codec.DecoderFactory {
    val builder = DefaultDecoderFactory.Builder(context).setEnableDecoderFallback(true)
    if (preferSoftware) builder.setMediaCodecSelector(MediaCodecSelector.PREFER_SOFTWARE)
    return builder.build()
}

@OptIn(UnstableApi::class)
private fun isDecoderFailure(exception: ExportException) =
    exception.errorCode == ExportException.ERROR_CODE_DECODER_INIT_FAILED ||
        exception.errorCode == ExportException.ERROR_CODE_DECODING_FAILED

@OptIn(UnstableApi::class)
internal class StudioEncoderFactory(
    private val delegate: Codec.EncoderFactory,
    private val audio: StudioAudioEnd? = null,
) : Codec.EncoderFactory by delegate {
    override fun audioNeedsEncoding() = audio?.hasSource == true || delegate.audioNeedsEncoding()

    override fun createForAudioEncoding(format: Format, logSessionId: LogSessionId?): Codec {
        val selected = delegate.createForAudioEncoding(format, logSessionId)
        return audio?.encoder(selected, format) ?: selected
    }

    override fun createForVideoEncoding(format: Format, logSessionId: LogSessionId?): Codec {
        val input =
            format.colorInfo
                ?.takeIf {
                    Build.VERSION.SDK_INT == Build.VERSION_CODES.Q &&
                        it.colorSpace == C.COLOR_SPACE_BT709
                }
                ?.let {
                    format
                        .buildUpon()
                        .setColorInfo(it.buildUpon().setColorSpace(C.COLOR_SPACE_BT601).build())
                        .build()
                } ?: format
        val codec = delegate.createForVideoEncoding(input, logSessionId)
        // Android 10's software AVC encoder leaves its input surface without a default size, so
        // frames rendered into it are 1x1 and the encoder rejects them. Relay them at the codec's
        // configured size, as recording already does in GlFrameRenderer.
        return if (
            Build.VERSION.SDK_INT == Build.VERSION_CODES.Q && codec.name == SOFTWARE_AVC_ENCODER
        )
            RelayedEncoderInputCodec(codec)
        else codec
    }
}

@OptIn(UnstableApi::class)
private class RelayedEncoderInputCodec(private val delegate: Codec) : Codec by delegate {
    private var relay: EncoderSurfaceRelay? = null

    override fun getInputSurface(): Surface {
        val direct = delegate.inputSurface
        val format = delegate.configurationFormat
        return relay?.input
            ?: EncoderSurfaceRelay(direct, format.width, format.height).also { relay = it }.input
    }

    override fun signalEndOfInputStream() {
        relay?.forward()
        delegate.signalEndOfInputStream()
    }

    override fun release() {
        relay?.release()
        relay = null
        delegate.release()
    }
}

private class EncoderSurfaceRelay(output: Surface, width: Int, height: Int) {
    private val thread = HandlerThread("so.cap.mobile.EncoderSurfaceRelay").apply { start() }
    private val handler = Handler(thread.looper)
    private val reader =
        ImageReader.newInstance(
            width,
            height,
            PixelFormat.RGBA_8888,
            2,
            HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_VIDEO_ENCODE,
        )
    private val writer =
        try {
            ImageWriter.newInstance(output, 2, PixelFormat.RGBA_8888)
        } catch (error: RuntimeException) {
            reader.close()
            thread.quitSafely()
            throw error
        }

    val input: Surface
        get() = reader.surface

    init {
        reader.setOnImageAvailableListener({ forward() }, handler)
    }

    @Synchronized
    fun forward() {
        while (true) {
            val image =
                try {
                    reader.acquireNextImage()
                } catch (_: RuntimeException) {
                    null
                } ?: break
            try {
                writer.queueInputImage(image)
            } catch (_: RuntimeException) {
                image.close()
            }
        }
    }

    fun release() {
        reader.setOnImageAvailableListener(null, null)
        reader.close()
        writer.close()
        thread.quitSafely()
    }
}

@OptIn(UnstableApi::class)
private fun exportMessage(exception: ExportException): Int =
    when (exception.errorCode) {
        ExportException.ERROR_CODE_ENCODER_INIT_FAILED,
        ExportException.ERROR_CODE_ENCODING_FORMAT_UNSUPPORTED -> R.string.export_failed_encoder
        else -> R.string.export_failed
    }

@OptIn(UnstableApi::class)
private fun hardwareFirst(mimeType: String): ImmutableList<MediaCodecInfo> =
    ImmutableList.sortedCopyOf(
        compareBy<MediaCodecInfo> { if (EncoderUtil.isHardwareAccelerated(it, mimeType)) 0 else 1 },
        EncoderUtil.getSupportedEncoders(mimeType),
    )

@OptIn(UnstableApi::class)
private fun screenSequence(
    context: Context,
    project: StudioProject,
    screen: File,
    output: StudioSize,
    frame: StudioFrame,
    withCamera: Boolean,
    motionBlur: Boolean,
    holdMs: Long,
): EditedMediaItemSequence {
    val display = frame.display
    val width = output.width.roundToInt()
    val height = output.height.roundToInt()
    val source = project.recording.screen
    val aspect = source.width.toDouble() / source.height
    val fitted =
        if (aspect >= output.width / output.height) output.width else output.height * aspect
    val placement = (display.width / fitted).toFloat()
    val background =
        BitmapOverlay.createStaticBitmapOverlay(
            backgroundWithHole(context, project, width, height, frame)
        )
    val overlays =
        listOfNotNull<TextureOverlay>(
            background,
            deviceOverlay(context, project, frame, width, height),
        )
    val effects =
        Effects(
            emptyList(),
            listOfNotNull(HideEffect.of(project, screen)) +
                listOf(
                    Presentation.createForWidthAndHeight(
                        width,
                        height,
                        Presentation.LAYOUT_SCALE_TO_FIT,
                    ),
                    MatrixTransformation { Matrix().apply { setScale(placement, placement) } },
                    OverlayEffect(overlays),
                    MatrixTransformation { timeUs -> zoomMatrix(project, output, display, timeUs) },
                ) +
                listOfNotNull(
                    ZoomBlur(project, output, display).takeIf { motionBlur },
                    CameraCutout(project, output, holdMs).takeIf { withCamera },
                ),
        )
    val items =
        project.clips.map { clip ->
            val item = clipped(screen, clip.start, clip.end, project.recording.duration)
            EditedMediaItem.Builder(item).setEffects(effects).build()
        }
    return EditedMediaItemSequence.Builder(setOf(C.TRACK_TYPE_AUDIO, C.TRACK_TYPE_VIDEO))
        .addItems(items)
        .build()
}

private fun zoomMatrix(
    project: StudioProject,
    output: StudioSize,
    display: StudioRect,
    timeUs: Long,
): Matrix {
    val zoom = StudioLayout.zoom(project.zoomSegments, timeUs / MICROS)
    if (zoom.scale <= 1.0) return Matrix()
    val span = 1 / zoom.scale
    val left = zoom.left(output, display)
    val top = zoom.top(output, display)
    return Matrix().apply {
        setScale(zoom.scale.toFloat(), zoom.scale.toFloat())
        postTranslate(((1 - 2 * left) / span - 1).toFloat(), (1 - (1 - 2 * top) / span).toFloat())
    }
}

@OptIn(UnstableApi::class)
private fun cameraSequence(
    project: StudioProject,
    camera: File,
    rect: StudioRect,
    hold: CameraHold?,
): EditedMediaItemSequence {
    val track = checkNotNull(project.recording.camera)
    val effects = buildList {
        if (project.camera.mirror)
            add(ScaleAndRotateTransformation.Builder().setScale(-1f, 1f).build())
        if (project.camera.shape == CameraShape.SQUARE) {
            val ratio = min(track.width, track.height).toFloat() / max(track.width, track.height)
            add(
                if (track.height >= track.width) Crop(-1f, 1f, -ratio, ratio)
                else Crop(-ratio, ratio, -1f, 1f)
            )
        }
        add(
            Presentation.createForWidthAndHeight(
                rect.width.roundToInt(),
                rect.height.roundToInt(),
                Presentation.LAYOUT_SCALE_TO_FIT_WITH_CROP,
            )
        )
    }
    val builder = EditedMediaItemSequence.Builder(setOf(C.TRACK_TYPE_VIDEO))
    cameraSequencePieces(
            project.clips,
            project.recording.cameraOffset,
            project.recording.cameraDuration,
            if (hold != null) CAMERA_HOLD_MILLIS else 0L,
        )
        .forEach { piece ->
            when (piece) {
                is CameraSequencePiece.Gap -> builder.addGap(piece.durationMs * 1000)
                is CameraSequencePiece.Hold ->
                    builder.addItem(
                        EditedMediaItem.Builder(checkNotNull(hold).item(piece.durationMs))
                            .setFrameRate(HOLD_FRAME_RATE)
                            .setEffects(Effects(emptyList(), effects))
                            .build()
                    )
                is CameraSequencePiece.Media ->
                    builder.addItem(
                        EditedMediaItem.Builder(clipped(camera, piece.startMs, piece.endMs))
                            .setRemoveAudio(true)
                            .setEffects(Effects(emptyList(), effects))
                            .build()
                    )
            }
        }
    return builder.build()
}

/** The camera's first frame as a still image, since a sequence cannot repeat a video's frame. */
internal class CameraHold private constructor(private val file: File) {
    @OptIn(UnstableApi::class)
    fun item(durationMs: Long): MediaItem =
        MediaItem.Builder().setUri(file.toURI().toString()).setImageDurationMs(durationMs).build()

    fun release() {
        file.delete()
    }

    companion object {
        fun of(camera: File, directory: File?): CameraHold? {
            val retriever = MediaMetadataRetriever()
            val frame =
                try {
                    retriever.setDataSource(camera.path)
                    retriever.getFrameAtTime(0, MediaMetadataRetriever.OPTION_CLOSEST)
                } catch (_: RuntimeException) {
                    null
                } finally {
                    retriever.release()
                } ?: return null
            var file: File? = null
            return try {
                val still = File.createTempFile("camera-hold", ".png", directory)
                file = still
                still.outputStream().use { frame.compress(Bitmap.CompressFormat.PNG, 100, it) }
                CameraHold(still)
            } catch (_: IOException) {
                file?.delete()
                null
            } finally {
                frame.recycle()
            }
        }
    }
}

private fun clipped(file: File, start: Double, end: Double, duration: Double): MediaItem {
    val item = clipped(file, (start * 1000).roundToLong(), (end * 1000).roundToLong())
    val natural = StudioNaturalEnd.of(end, duration) ?: return item
    return item.buildUpon().setTag(natural).build()
}

private fun clipped(file: File, startMs: Long, endMs: Long): MediaItem =
    MediaItem.Builder()
        .setUri(file.toURI().toString())
        .setClippingConfiguration(
            MediaItem.ClippingConfiguration.Builder()
                .setStartPositionMs(startMs)
                .setEndPositionMs(endMs)
                .build()
        )
        .build()

private fun backgroundWithHole(
    context: Context,
    project: StudioProject,
    width: Int,
    height: Int,
    frame: StudioFrame,
): Bitmap {
    val display = frame.display
    val radius = frame.displayRadius
    val image = androidx.compose.ui.graphics.ImageBitmap(width, height)
    val wallpaper =
        (project.background.source as? BackgroundSource.Wallpaper)?.let { source ->
            Wallpaper.of(source.id)?.let {
                BitmapFactory.decodeResource(context.resources, it.image)?.asImageBitmap()
            }
        }
    draw(image, width, height) { drawBackground(project.background.source, wallpaper) }
    val bitmap = image.asAndroidBitmap()
    val canvas = android.graphics.Canvas(bitmap)
    val left = display.x.toFloat()
    val top = display.y.toFloat()
    val right = display.right.toFloat()
    val bottom = display.bottom.toFloat()
    val corner = radius.toFloat()
    val shadow = frame.shadow
    val device = frame.device
    if (shadow.opacity > 0) {
        val paint =
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = android.graphics.Color.BLACK
                setShadowLayer(
                    max(1f, shadow.blur.toFloat()),
                    0f,
                    shadow.offsetY.toFloat(),
                    Color.Black.copy(alpha = shadow.opacity.toFloat()).toArgb(),
                )
            }
        val body = device?.body ?: display
        val bodyCorner = (device?.bodyRadius ?: radius).toFloat()
        canvas.drawRoundRect(
            body.x.toFloat(),
            body.y.toFloat(),
            body.right.toFloat(),
            body.bottom.toFloat(),
            bodyCorner,
            bodyCorner,
            paint,
        )
    }
    val hole =
        Paint(Paint.ANTI_ALIAS_FLAG).apply { xfermode = PorterDuffXfermode(PorterDuff.Mode.CLEAR) }
    canvas.drawRoundRect(left, top, right, bottom, corner, corner, hole)
    if (project.background.device.line) {
        val line =
            Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = android.graphics.Color.rgb(0x1B, 0x1B, 0x1B)
                style = Paint.Style.STROKE
                strokeWidth = (width * 3f / 412f).coerceAtLeast(1f)
            }
        canvas.drawRoundRect(left, top, right, bottom, corner, corner, line)
    }
    if (device != null) {
        draw(image, width, height) { drawDeviceBody(device, project.background.device.finish) }
    }
    return bitmap
}

private fun draw(image: ImageBitmap, width: Int, height: Int, block: DrawScope.() -> Unit) =
    CanvasDrawScope()
        .draw(
            Density(1f),
            LayoutDirection.Ltr,
            Canvas(image),
            Size(width.toFloat(), height.toFloat()),
            block,
        )

@OptIn(UnstableApi::class)
internal fun deviceOverlay(
    context: Context,
    project: StudioProject,
    frame: StudioFrame,
    width: Int,
    height: Int,
): TextureOverlay? {
    val style = project.background.device
    val hole = frame.device != null && style.punchHole
    if (!hole && !style.cleanStatusBar) return null
    val looks = project.recording.insets.map { it.look(style.cleanStatusBar) }.distinct()
    if (!hole && looks.isEmpty()) return null
    val text = exportTextMeasurer(context)
    val track = project.recording.screen
    val display = frame.display
    val scale = display.width / track.width
    val drawn =
        looks
            .ifEmpty { listOf(null) }
            .associateWith { look ->
                val statusBar =
                    look
                        ?.let { StatusBars.geometry(it.insets, track) }
                        ?.placed(scale, display.x, display.y)
                val bar = statusBar?.takeIf { style.cleanStatusBar }
                val punch = if (hole) DeviceFrames.punchHole(display, statusBar) else null
                val areas =
                    listOfNotNull(
                        bar?.bar,
                        punch?.let {
                            StudioRect(
                                it.x - it.radius,
                                it.y - it.radius,
                                2 * it.radius,
                                2 * it.radius,
                            )
                        },
                    )
                val left =
                    areas.minOfOrNull { it.x }?.let { floor(it).toInt() }?.coerceIn(0, width - 1)
                        ?: 0
                val top =
                    areas.minOfOrNull { it.y }?.let { floor(it).toInt() }?.coerceIn(0, height - 1)
                        ?: 0
                val right =
                    areas
                        .maxOfOrNull { it.right }
                        ?.let { ceil(it).toInt() }
                        ?.coerceIn(left + 1, width) ?: 1
                val bottom =
                    areas
                        .maxOfOrNull { it.bottom }
                        ?.let { ceil(it).toInt() }
                        ?.coerceIn(top + 1, height) ?: 1
                val image = ImageBitmap(right - left, bottom - top)
                draw(image, right - left, bottom - top) {
                    translate(-left.toFloat(), -top.toFloat()) {
                        if (bar != null) {
                            clipPath(
                                Path().apply {
                                    addRoundRect(
                                        RoundRect(
                                            display.toRect(),
                                            CornerRadius(frame.displayRadius.toFloat()),
                                        )
                                    )
                                }
                            ) {
                                drawStatusBar(StatusBars.layout(bar), look.barColor, text)
                            }
                        }
                        if (punch != null) drawPunchHole(punch)
                    }
                }
                PlacedBitmap(
                    image.asAndroidBitmap(),
                    StaticOverlaySettings.Builder()
                        .setBackgroundFrameAnchor(
                            (left + right).toFloat() / width - 1,
                            1 - (top + bottom).toFloat() / height,
                        )
                        .build(),
                )
            }
    return InsetOverlay(project, style.cleanStatusBar, drawn)
}

private data class BarLook(val insets: ScreenInsets, val barColor: Rgb?)

private fun InsetSpan.look(withColor: Boolean): BarLook =
    BarLook(insets, barColor.takeIf { withColor })

@OptIn(UnstableApi::class)
private class PlacedBitmap(val bitmap: Bitmap, val settings: OverlaySettings)

@OptIn(UnstableApi::class)
private class InsetOverlay(
    private val project: StudioProject,
    private val withColor: Boolean,
    private val drawn: Map<BarLook?, PlacedBitmap>,
) : BitmapOverlay() {
    private fun at(presentationTimeUs: Long): PlacedBitmap =
        drawn[project.insetsAt(presentationTimeUs / MICROS)?.look(withColor)]
            ?: drawn.values.first()

    override fun getBitmap(presentationTimeUs: Long): Bitmap = at(presentationTimeUs).bitmap

    override fun getOverlaySettings(presentationTimeUs: Long): OverlaySettings =
        at(presentationTimeUs).settings
}

@OptIn(UnstableApi::class)
private class CameraPlacement(
    private val project: StudioProject,
    private val output: StudioSize,
    private val full: StudioRect?,
    private val holdMs: Long,
) : VideoCompositorSettings {
    override fun getOutputSize(inputSizes: List<MediaSize>): MediaSize = inputSizes.first()

    override fun getOverlaySettings(inputId: Int, presentationTimeUs: Long): OverlaySettings {
        val track = project.recording.camera
        if (inputId == 0 || full == null || track == null)
            return StaticOverlaySettings.Builder().build()
        val seconds = presentationTimeUs / MICROS
        if (
            !cameraCovers(
                project.clips,
                project.recording.cameraOffset,
                seconds,
                project.recording.cameraDuration,
                holdMs,
            )
        ) {
            return StaticOverlaySettings.Builder().setAlphaScale(0f).build()
        }
        val zoom = StudioLayout.zoom(project.zoomSegments, presentationTimeUs / MICROS)
        val rect = StudioLayout.camera(project.camera, track, output, zoom.progress)
        val scale = (rect.width / full.width).toFloat()
        val centreX = rect.x + rect.width / 2
        val centreY = rect.y + rect.height / 2
        return StaticOverlaySettings.Builder()
            .setScale(scale, scale)
            .setBackgroundFrameAnchor(
                (2 * centreX / output.width - 1).toFloat(),
                (1 - 2 * centreY / output.height).toFloat(),
            )
            .build()
    }
}

@OptIn(UnstableApi::class)
private class CameraCutout(
    private val project: StudioProject,
    private val output: StudioSize,
    private val holdMs: Long,
) : GlEffect {
    override fun toGlShaderProgram(context: Context, useHdr: Boolean): BaseGlShaderProgram =
        CameraCutoutProgram(useHdr) { timeUs ->
            val seconds = timeUs / MICROS
            val track = project.recording.camera
            if (
                track == null ||
                    !cameraCovers(
                        project.clips,
                        project.recording.cameraOffset,
                        seconds,
                        project.recording.cameraDuration,
                        holdMs,
                    )
            )
                return@CameraCutoutProgram NO_HOLE
            val zoom = StudioLayout.zoom(project.zoomSegments, seconds)
            val rect = StudioLayout.camera(project.camera, track, output, zoom.progress)
            val radius =
                project.camera.rounding.coerceIn(0.0, 100.0) / 100.0 *
                    0.5 *
                    min(rect.width, rect.height)
            floatArrayOf(
                (rect.x + rect.width / 2).toFloat(),
                (output.height - rect.y - rect.height / 2).toFloat(),
                (rect.width / 2).toFloat(),
                (rect.height / 2).toFloat(),
                radius.toFloat(),
            )
        }
}

@OptIn(UnstableApi::class)
private class CameraCutoutProgram(useHdr: Boolean, private val hole: (Long) -> FloatArray) :
    BaseGlShaderProgram(useHdr, 1) {
    private val program =
        try {
            GlProgram(VERTEX_SHADER, FRAGMENT_SHADER).apply {
                setBufferAttribute(
                    "aFramePosition",
                    GlUtil.getNormalizedCoordinateBounds(),
                    GlUtil.HOMOGENEOUS_COORDINATE_VECTOR_SIZE,
                )
            }
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure)
        }

    override fun configure(inputWidth: Int, inputHeight: Int): MediaSize =
        MediaSize(inputWidth, inputHeight)

    override fun drawFrame(inputTexId: Int, presentationTimeUs: Long) {
        val shape = hole(presentationTimeUs)
        try {
            program.use()
            program.setSamplerTexIdUniform("uTexSampler", inputTexId, 0)
            program.setFloatsUniform("uHole", shape.copyOf(4))
            program.setFloatUniform("uRadius", shape[4])
            program.bindAttributesAndUniforms()
            GLES20.glDisable(GLES20.GL_BLEND)
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
            GlUtil.checkGlError()
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure, presentationTimeUs)
        }
    }

    override fun release() {
        super.release()
        try {
            program.delete()
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure)
        }
    }
}

@OptIn(UnstableApi::class)
private class ZoomBlur(
    private val project: StudioProject,
    private val output: StudioSize,
    private val display: StudioRect,
) : GlEffect {
    override fun toGlShaderProgram(context: Context, useHdr: Boolean): BaseGlShaderProgram =
        ZoomBlurProgram(useHdr) { timeUs ->
            StudioLayout.motion(project.zoomSegments, output, display, timeUs / MICROS, SHUTTER)
        }
}

@OptIn(UnstableApi::class)
private class ZoomBlurProgram(useHdr: Boolean, private val motion: (Long) -> StudioMotion) :
    BaseGlShaderProgram(useHdr, 1) {
    private val program =
        try {
            GlProgram(VERTEX_SHADER, BLUR_SHADER).apply {
                setBufferAttribute(
                    "aFramePosition",
                    GlUtil.getNormalizedCoordinateBounds(),
                    GlUtil.HOMOGENEOUS_COORDINATE_VECTOR_SIZE,
                )
            }
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure)
        }

    override fun configure(inputWidth: Int, inputHeight: Int): MediaSize =
        MediaSize(inputWidth, inputHeight)

    override fun drawFrame(inputTexId: Int, presentationTimeUs: Long) {
        val moving = motion(presentationTimeUs)
        try {
            program.use()
            program.setSamplerTexIdUniform("uTexSampler", inputTexId, 0)
            program.setFloatUniform("uScale", moving.scale.toFloat())
            program.setFloatsUniform("uShift", floatArrayOf(moving.x.toFloat(), moving.y.toFloat()))
            program.bindAttributesAndUniforms()
            GLES20.glDisable(GLES20.GL_BLEND)
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
            GlUtil.checkGlError()
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure, presentationTimeUs)
        }
    }

    override fun release() {
        super.release()
        try {
            program.delete()
        } catch (failure: GlUtil.GlException) {
            throw VideoFrameProcessingException(failure)
        }
    }
}

private const val SHUTTER = 1.0 / 30

private const val BLUR_SHADER =
    """
precision mediump float;
uniform sampler2D uTexSampler;
uniform float uScale;
uniform vec2 uShift;
varying vec2 vTexSamplingCoord;
void main() {
  vec2 point = vec2(vTexSamplingCoord.x, 1.0 - vTexSamplingCoord.y);
  vec2 shift = point * uScale + uShift;
  shift.y = -shift.y;
  if (length(shift) < 0.0005) {
    gl_FragColor = texture2D(uTexSampler, vTexSamplingCoord);
    return;
  }
  vec4 sum = vec4(0.0);
  for (int tap = 0; tap < 12; tap++) {
    sum += texture2D(uTexSampler, vTexSamplingCoord + shift * (float(tap) / 11.0 - 0.5));
  }
  gl_FragColor = sum / 12.0;
}
"""

private val NO_HOLE = floatArrayOf(-1e4f, -1e4f, 0f, 0f, 0f)

private const val MICROS = 1_000_000.0
private const val HOLD_FRAME_RATE = 30
private const val TAG = "StudioExporter"
private const val PROGRESS_MILLIS = 250L
private const val SOFTWARE_AVC_ENCODER = "c2.android.avc.encoder"

private const val VERTEX_SHADER =
    """
attribute vec4 aFramePosition;
varying vec2 vTexSamplingCoord;
void main() {
  gl_Position = aFramePosition;
  vTexSamplingCoord = aFramePosition.xy * 0.5 + 0.5;
}
"""

private const val FRAGMENT_SHADER =
    """
precision mediump float;
uniform sampler2D uTexSampler;
uniform vec4 uHole;
uniform float uRadius;
varying vec2 vTexSamplingCoord;
void main() {
  vec4 color = texture2D(uTexSampler, vTexSamplingCoord);
  vec2 inset = abs(gl_FragCoord.xy - uHole.xy) - (uHole.zw - vec2(uRadius));
  float distance = length(max(inset, 0.0)) + min(max(inset.x, inset.y), 0.0) - uRadius;
  gl_FragColor = vec4(color.rgb, color.a * clamp(0.5 + distance, 0.0, 1.0));
}
"""
