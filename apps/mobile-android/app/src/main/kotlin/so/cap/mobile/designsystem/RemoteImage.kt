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
                    remember(request, context) {
                        ImageRequest.Builder(context)
                            .data(request.url)
                            .memoryCacheKey(request.storageKey)
                            .diskCacheKey(request.storageKey)
                            .size(request.maxPixelSize)
                            .scale(Scale.FIT)
                            .crossfade(CapMotion.IMAGE_FADE_MILLIS)
                            .build()
                    },
                contentDescription = null,
                imageLoader = loader,
                modifier = Modifier.matchParentSize(),
                onSuccess = { loadedKey = request.storageKey },
                contentScale = ContentScale.Crop,
            )
        }
    }
}
