package so.cap.mobile.features.cap

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import coil3.Image as LoadedImage
import coil3.ImageLoader
import coil3.asImage
import coil3.compose.asPainter
import coil3.memory.MemoryCache
import coil3.request.ImageRequest
import coil3.request.SuccessResult
import coil3.size.Scale
import so.cap.kit.CapSummary
import so.cap.kit.SafeUrl
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.designsystem.thumbnailBucket

/**
 * The still that stands in for the video. The library has already drawn it, so the copy it left in
 * memory is on screen in the first frame, and its shape is known before the video has loaded.
 */
internal class Poster(image: LoadedImage?) {
    var image by mutableStateOf(image)
        internal set

    var failed by mutableStateOf(false)
        internal set

    val aspect: Float?
        get() = image?.let { if (it.height > 0) it.width.toFloat() / it.height else null }
}

@Composable
internal fun rememberPoster(id: String, cap: CapSummary?): Poster {
    val loader = LocalImageLoader.current
    val context = LocalContext.current
    val width = LocalWindowInfo.current.containerSize.width
    val key = cap?.let {
        it.thumbnailCacheKey ?: "cap-thumbnail:${it.id}:${it.updatedAt.toEpochMilli()}"
    }
    val url = SafeUrl.media(cap?.thumbnailUrl, LocalCapEnvironment.current)
    val poster =
        remember(id, cap?.id) {
            Poster(key?.let { loader?.drawn(it) } ?: loader?.drawn(recorded(id)))
        }
    LaunchedEffect(poster, loader, url, key, width) {
        if (loader == null || url == null || key == null) {
            poster.failed = cap != null
            return@LaunchedEffect
        }
        val size = thumbnailBucket(width.toFloat())
        val result =
            loader.execute(
                ImageRequest.Builder(context)
                    .data(url)
                    .memoryCacheKey("$key@$size")
                    .diskCacheKey("$key@$size")
                    .size(size)
                    .scale(Scale.FIT)
                    .build()
            )
        if (result is SuccessResult) poster.image = result.image
        poster.failed = poster.image == null
    }
    return poster
}

private fun recorded(id: String) = "cap-recorded:$id"

/** Until the server has a picture of a new recording, the phone's own stands in for the video. */
internal fun ImageLoader.keepRecorded(id: String, picture: ImageBitmap) {
    memoryCache?.set(
        MemoryCache.Key("${recorded(id)}@${picture.width}"),
        MemoryCache.Value(picture.asAndroidBitmap().asImage()),
    )
}

private fun ImageLoader.drawn(key: String): LoadedImage? {
    val memory = memoryCache ?: return null
    val best =
        memory.keys
            .filter { it.key.startsWith("$key@") }
            .maxByOrNull { it.key.substringAfterLast('@').toIntOrNull() ?: 0 } ?: return null
    return memory[best]?.image
}

@Composable
internal fun PosterImage(
    poster: Poster,
    modifier: Modifier = Modifier,
    contentDescription: String? = null,
) {
    val image = poster.image
    if (image == null) {
        Box(modifier.fillMaxSize().background(CapTheme.colors.tray))
        return
    }
    val context = LocalContext.current
    Image(
        remember(image) { image.asPainter(context) },
        contentDescription = contentDescription,
        modifier = modifier.fillMaxSize(),
        contentScale = ContentScale.Crop,
    )
}
