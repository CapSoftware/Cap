package so.cap.mobile.features.cap

import android.content.Context
import android.net.Uri
import androidx.annotation.OptIn
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.util.UnstableApi
import androidx.media3.database.StandaloneDatabaseProvider
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.FileDataSource
import androidx.media3.datasource.cache.CacheDataSource
import androidx.media3.datasource.cache.CacheKeyFactory
import androidx.media3.datasource.cache.ContentMetadata
import androidx.media3.datasource.cache.ContentMetadataMutations
import androidx.media3.datasource.cache.LeastRecentlyUsedCacheEvictor
import androidx.media3.datasource.cache.SimpleCache
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.SeekParameters
import androidx.media3.exoplayer.hls.HlsDataSourceFactory
import androidx.media3.exoplayer.hls.HlsMediaSource
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import java.io.File
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.PlaybackKind
import so.cap.kit.RemoteBytes

@OptIn(UnstableApi::class)
object WatchedCache {
    private const val EMPTIED = "emptied"
    private const val MAX_BYTES = 256L * 1024 * 1024
    private var cache: SimpleCache? = null

    fun directory(context: Context): File = context.cacheDir.resolve("watched")

    @Synchronized
    fun get(context: Context): SimpleCache =
        cache
            ?: SimpleCache(
                    directory(context),
                    LeastRecentlyUsedCacheEvictor(MAX_BYTES),
                    StandaloneDatabaseProvider(context.applicationContext),
                )
                .also { cache = it }

    /** What is here of a video that was played as one file, for the editor to start from. */
    fun kept(context: Context, id: String, version: Long): RemoteBytes.Kept? {
        val watched = get(context)
        val key = key(id, version)
        val length = ContentMetadata.getContentLength(watched.getContentMetadata(key))
        if (length <= 0) return null
        val pieces =
            watched.getCachedSpans(key).mapNotNull { span ->
                span.file?.let { RemoteBytes.Piece(span.position, span.length, it) }
            }
        return RemoteBytes.Kept(length, pieces)
    }

    internal fun key(id: String, version: Long?) = "$id:$version"

    fun clear(context: Context) {
        val watched = get(context)
        watched.keys.toList().forEach(watched::removeResource)
        // The index on disk goes on naming every Cap until something else is written to it.
        watched.applyContentMetadataMutations(EMPTIED, ContentMetadataMutations())
    }
}

@OptIn(UnstableApi::class)
internal class PlayerEngine(private val context: Context, client: OkHttpClient) {
    class Lease(val player: ExoPlayer, val failedDecoders: FailedDecoderTracker) {
        val screen = VideoScreen().also { player.setVideoSurface(it.surface) }

        fun release() {
            player.release()
            screen.release()
        }
    }

    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val network = OkHttpDataSource.Factory(client)
    private val phone = FileDataSource.Factory()
    private var idle: Lease? = null
    private var cooling: Job? = null

    init {
        scope.launch(Dispatchers.IO) { WatchedCache.get(context) }
    }

    fun acquire(): Lease {
        cooling?.cancel()
        val warm = idle
        idle = null
        return warm ?: create()
    }

    // A decoder left warm starts the next video sooner, but phones have few of them and the
    // editors need one too, so it is given up soon after the last video closes.
    fun recycle(lease: Lease) {
        lease.failedDecoders.reset()
        if (idle != null) {
            lease.release()
            return
        }
        lease.player.run {
            playWhenReady = false
            setScrubbingModeEnabled(false)
            setSeekParameters(SeekParameters.EXACT)
            trackSelectionParameters = trackSelectionParameters.buildUpon().clearOverrides().build()
            clearMediaItems()
        }
        idle = lease
        cooling = scope.launch {
            delay(WARM_FOR)
            idle?.player?.stop()
        }
    }

    fun source(id: String, version: Long?, url: String, kind: PlaybackKind, item: MediaItem) =
        mediaSource(WatchedCache.key(id, version), version != null, url, kind, item)

    private fun mediaSource(
        prefix: String,
        cacheable: Boolean,
        url: String,
        kind: PlaybackKind,
        item: MediaItem,
    ): MediaSource {
        val source = if (item.localConfiguration?.uri?.scheme == "file") phone else network
        val media = if (cacheable) cached(prefix) else source
        return when (kind) {
            PlaybackKind.MP4 ->
                ProgressiveMediaSource.Factory(media)
                    .createMediaSource(item.buildUpon().setCustomCacheKey(prefix).build())
            // Playlists hold signed segment links that expire, so only the segments are kept.
            PlaybackKind.HLS ->
                HlsMediaSource.Factory(
                        HlsDataSourceFactory { type ->
                            if (type == C.DATA_TYPE_MEDIA) media.createDataSource()
                            else source.createDataSource()
                        }
                    )
                    .createMediaSource(item.buildUpon().setUri(url).build())
        }
    }

    private fun cached(prefix: String): DataSource.Factory {
        val keys = CacheKeyFactory { spec -> spec.key ?: "$prefix:${spec.uri.unsigned()}" }
        return DataSource.Factory {
            CacheDataSource.Factory()
                .setCache(WatchedCache.get(context))
                .setUpstreamDataSourceFactory(network)
                .setCacheKeyFactory(keys)
                .setFlags(CacheDataSource.FLAG_IGNORE_CACHE_ON_ERROR)
                .createDataSource()
        }
    }

    private fun create(): Lease {
        val failedDecoders = FailedDecoderTracker()
        val selector = MediaCodecSelector { mimeType, secure, tunneling ->
            failedDecoders.filter(
                MediaCodecSelector.DEFAULT.getDecoderInfos(mimeType, secure, tunneling)
            )
        }
        val player =
            ExoPlayer.Builder(
                    context,
                    DefaultRenderersFactory(context).setMediaCodecSelector(selector),
                )
                .setLoadControl(
                    DefaultLoadControl.Builder()
                        .setBufferDurationsMsForStreaming(
                            DefaultLoadControl.DEFAULT_MIN_BUFFER_MS,
                            DefaultLoadControl.DEFAULT_MAX_BUFFER_MS,
                            START_BUFFER_MILLIS,
                            DefaultLoadControl.DEFAULT_BUFFER_FOR_PLAYBACK_MS,
                        )
                        .setBackBuffer(BACK_BUFFER_MILLIS, true)
                        .build()
                )
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(C.USAGE_MEDIA)
                        .setContentType(C.AUDIO_CONTENT_TYPE_MOVIE)
                        .build(),
                    true,
                )
                .setSeekBackIncrementMs(CapPlayer.SKIP_MILLIS)
                .setSeekForwardIncrementMs(CapPlayer.SKIP_MILLIS)
                .setHandleAudioBecomingNoisy(true)
                .build()
        return Lease(player, failedDecoders)
    }

    fun close() {
        cooling?.cancel()
        idle?.release()
        idle = null
    }

    private companion object {
        val WARM_FOR = 8.seconds
        const val START_BUFFER_MILLIS = 250
        const val BACK_BUFFER_MILLIS = 20_000
    }
}

private val SIGNATURE = Regex("^(x-amz-.*|awsaccesskeyid|signature|expires|policy|key-pair-id)$")

internal fun Uri.unsigned(): String {
    if (query == null) return toString()
    val kept = queryParameterNames.filterNot { SIGNATURE.matches(it.lowercase()) }.sorted()
    val base = buildUpon().clearQuery()
    for (name in kept) for (value in getQueryParameters(name)) base.appendQueryParameter(
        name,
        value,
    )
    return base.build().toString()
}
