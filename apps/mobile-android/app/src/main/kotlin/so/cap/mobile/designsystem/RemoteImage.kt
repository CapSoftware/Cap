package so.cap.mobile.designsystem

import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import coil3.ImageLoader
import coil3.compose.AsyncImage
import coil3.memory.MemoryCache
import coil3.request.ImageRequest
import coil3.request.crossfade
import coil3.size.Scale
import so.cap.kit.CapEnvironment

val LocalImageLoader = staticCompositionLocalOf<ImageLoader?> { null }

val LocalCapEnvironment = staticCompositionLocalOf { CapEnvironment.PRODUCTION }

data class RemoteImageRequest(val url: String, val cacheKey: String = url, val maxPixelSize: Int) {
    val storageKey: String
        get() = "$cacheKey@$maxPixelSize"
}

@Composable
fun RemoteImage(
    request: RemoteImageRequest?,
    modifier: Modifier = Modifier,
    onError: () -> Unit = {},
    placeholder: @Composable () -> Unit,
) {
    val loader = LocalImageLoader.current
    val context = LocalContext.current
    var loadedKey by remember { mutableStateOf<String?>(null) }
    Box(modifier = modifier, propagateMinConstraints = true) {
        if (request == null || loader == null || loadedKey != request.storageKey) {
            placeholder()
        }
        if (request != null && loader != null) {
            AsyncImage(
                model =
                    remember(request, context, loader) {
                        ImageRequest.Builder(context)
                            .data(request.url)
                            .memoryCacheKey(request.storageKey)
                            .diskCacheKey(request.cacheKey)
                            .placeholderMemoryCacheKey(loader.anySizeOf(request))
                            .size(request.maxPixelSize)
                            .scale(Scale.FIT)
                            .crossfade(CapMotion.IMAGE_FADE_MILLIS)
                            .build()
                    },
                contentDescription = null,
                imageLoader = loader,
                modifier = Modifier.matchParentSize(),
                onSuccess = { loadedKey = request.storageKey },
                onError = { onError() },
                contentScale = ContentScale.Crop,
            )
        }
    }
}

// Any size of the same picture is better than an empty box while the right one loads.
private fun ImageLoader.anySizeOf(request: RemoteImageRequest): MemoryCache.Key? =
    memoryCache?.keys?.firstOrNull { it.key.startsWith("${request.cacheKey}@") }
