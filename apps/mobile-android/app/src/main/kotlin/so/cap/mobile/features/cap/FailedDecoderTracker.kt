package so.cap.mobile.features.cap

import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.mediacodec.MediaCodecDecoderException
import androidx.media3.exoplayer.mediacodec.MediaCodecInfo
import java.util.concurrent.CopyOnWriteArraySet

@OptIn(UnstableApi::class)
internal class FailedDecoderTracker {
    private val excludedNames = CopyOnWriteArraySet<String>()

    fun filter(decoderInfos: List<MediaCodecInfo>): List<MediaCodecInfo> =
        if (excludedNames.isEmpty()) decoderInfos
        else decoderInfos.filterNot { it.name in excludedNames }

    fun reset() = excludedNames.clear()

    fun excludeFailedDecoder(error: Throwable): Boolean {
        var cause: Throwable? = error
        while (cause != null) {
            if (cause is MediaCodecDecoderException) {
                val codecInfo = cause.codecInfo ?: return false
                return excludedNames.add(codecInfo.name)
            }
            cause = cause.cause
        }
        return false
    }
}
