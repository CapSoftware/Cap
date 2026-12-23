package so.cap.mobile.features.settings

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Matrix
import android.net.Uri
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import java.io.IOException
import kotlin.math.min
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.EncodedImage
import so.cap.kit.PhotoCrop
import so.cap.mobile.R
import so.cap.mobile.app.ImageEncoder
import so.cap.mobile.app.ImageEncodingException
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

class CroppedPhoto(val image: ImageBitmap, val upload: EncodedImage)

internal suspend fun readPhoto(
    context: Context,
    uri: Uri,
): Bitmap =
    withContext(Dispatchers.Default) {
        val data =
            try {
                context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
            } catch (_: IOException) {
                null
            } catch (_: SecurityException) {
                null
            }
        data?.let { ImageEncoder.downsample(it, WORKING_EDGE) }
            ?: throw ImageEncodingException(ImageEncoder.UNREADABLE)
    }

@Composable
internal fun PhotoCropper(
    uri: Uri,
    round: Boolean,
    onUse: (CroppedPhoto) -> Unit,
    onFailure: (String) -> Unit,
    onCancel: () -> Unit,
) {
    val context = LocalContext.current
    var photo by remember(uri) { mutableStateOf<Bitmap?>(null) }
    LaunchedEffect(uri) {
        try {
            photo = readPhoto(context, uri)
        } catch (failure: ImageEncodingException) {
            onFailure(failure.description)
        }
    }
    Dialog(
        onCancel,
        DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        PhotoCropperContent(photo, round, onUse, onFailure, onCancel)
    }
}

@Composable
internal fun PhotoCropperContent(
    photo: Bitmap?,
    round: Boolean,
    onUse: (CroppedPhoto) -> Unit,
    onFailure: (String) -> Unit,
    onCancel: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var shown by remember(photo) { mutableStateOf(photo) }
    var crop by remember(photo) { mutableStateOf(photo?.let { PhotoCrop(it.width, it.height) }) }
    var working by remember(photo) { mutableStateOf(false) }
    Box(Modifier.fillMaxSize().background(CapTheme.colors.viewer)) {
        Column(Modifier.fillMaxSize().safeDrawingPadding()) {
            Text(
                stringResource(R.string.photo_crop_title),
                Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 18.dp),
                style = CapType.control,
                color = Color.White,
                textAlign = TextAlign.Center,
            )
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                val image = shown
                val current = crop
                if (image == null || current == null) {
                    CircularProgressIndicator(color = Color.White, strokeWidth = 2.dp)
                } else {
                    CropStage(image, current, round) { crop = it }
                }
            }
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                MediaTextButton(stringResource(R.string.settings_cancel), onCancel)
                Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                    MediaTextButton(
                        stringResource(R.string.photo_crop_turn),
                        enabled = crop != null && !working,
                        onClick = {
                            val image = shown
                            val current = crop
                            if (image != null && current != null) {
                                shown = image.turned()
                                crop = current.turned()
                            }
                        },
                    )
                }
                MediaTextButton(
                    stringResource(R.string.photo_crop_use),
                    enabled = crop != null && !working,
                    strong = true,
                    onClick = {
                        val image = shown ?: return@MediaTextButton
                        val current = crop ?: return@MediaTextButton
                        working = true
                        scope.launch {
                            try {
                                onUse(
                                    withContext(Dispatchers.Default) {
                                        val cut = ImageEncoder.cropForUpload(image, current)
                                        CroppedPhoto(
                                            cut.asImageBitmap(),
                                            ImageEncoder.encodeForUpload(cut),
                                        )
                                    }
                                )
                            } catch (failure: ImageEncodingException) {
                                onFailure(failure.description)
                            }
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun CropStage(
    photo: Bitmap,
    crop: PhotoCrop,
    round: Boolean,
    onCrop: (PhotoCrop) -> Unit,
) {
    val image = remember(photo) { photo.asImageBitmap() }
    val shade = remember { Path().apply { fillType = PathFillType.EvenOdd } }
    val current by rememberUpdatedState(crop)
    val change by rememberUpdatedState(onCrop)
    val description = stringResource(R.string.photo_crop_description)
    Canvas(
        Modifier.fillMaxSize()
            .clipToBounds()
            .semantics { contentDescription = description }
            .pointerInput(Unit) {
                detectTransformGestures { centroid, pan, zoom, _ ->
                    val frame = min(size.width, size.height) - 2 * FRAME_MARGIN.toPx()
                    change(
                        current.moved(
                            pan.x.toDouble(),
                            pan.y.toDouble(),
                            zoom.toDouble(),
                            centroid.x - size.width / 2.0,
                            centroid.y - size.height / 2.0,
                            frame.toDouble(),
                        )
                    )
                }
            }
            .pointerInput(Unit) {
                detectTapGestures(
                    onDoubleTap = { at ->
                        val frame = min(size.width, size.height) - 2 * FRAME_MARGIN.toPx()
                        change(
                            current.moved(
                                0.0,
                                0.0,
                                if (current.zoom > 1.01) 1 / current.zoom else 2.0,
                                at.x - size.width / 2.0,
                                at.y - size.height / 2.0,
                                frame.toDouble(),
                            )
                        )
                    }
                )
            }
    ) {
        val frame = min(size.width, size.height) - 2 * FRAME_MARGIN.toPx()
        val scale = (frame / crop.side).toFloat()
        val left = center.x - (crop.centerX * scale).toFloat()
        val top = center.y - (crop.centerY * scale).toFloat()
        drawImage(
            image,
            dstOffset = IntOffset(left.roundToInt(), top.roundToInt()),
            dstSize =
                IntSize((crop.width * scale).roundToInt(), (crop.height * scale).roundToInt()),
            filterQuality = FilterQuality.Medium,
        )
        val window = Rect(Offset(center.x - frame / 2, center.y - frame / 2), Size(frame, frame))
        val corner = CornerRadius(if (round) frame / 2 else frame * ICON_ROUNDING)
        shade.rewind()
        shade.fillType = PathFillType.EvenOdd
        shade.addRect(Rect(Offset.Zero, size))
        shade.addRoundRect(RoundRect(window, corner))
        drawPath(shade, SHADE)
        drawRoundRect(
            Color.White.copy(alpha = 0.9f),
            window.topLeft,
            window.size,
            corner,
            Stroke(1.5.dp.toPx()),
        )
    }
}

@Composable
private fun MediaTextButton(
    text: String,
    onClick: () -> Unit,
    enabled: Boolean = true,
    strong: Boolean = false,
) {
    Box(
        Modifier.defaultMinSize(minHeight = CapTheme.touchTarget)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text,
            style = if (strong) CapType.control else CapType.bodyText,
            color = Color.White.copy(alpha = if (enabled) 1f else 0.45f),
        )
    }
}

private fun Bitmap.turned(): Bitmap =
    Bitmap.createBitmap(this, 0, 0, width, height, Matrix().apply { postRotate(90f) }, true)

private val SHADE = Color(0xB3081A3D)
private val FRAME_MARGIN = 24.dp
private const val ICON_ROUNDING = 0.28f
private const val WORKING_EDGE = 2048
