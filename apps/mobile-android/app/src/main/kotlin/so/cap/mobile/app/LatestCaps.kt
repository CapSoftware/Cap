package so.cap.mobile.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Shader
import androidx.core.graphics.createBitmap
import coil3.ImageLoader
import coil3.request.CachePolicy
import coil3.request.ImageRequest
import coil3.request.SuccessResult
import coil3.request.allowHardware
import coil3.size.Scale
import coil3.toBitmap
import java.io.IOException
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import so.cap.kit.Bootstrap
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapEnvironment
import so.cap.kit.CapSummary
import so.cap.kit.CapsPage
import so.cap.kit.SafeUrl
import so.cap.kit.SnapshotCache
import so.cap.mobile.features.home.FOLDER_PEEKS

class LatestCap(val cap: CapSummary, val picture: Bitmap?)

class LatestCaps(
    private val context: Context,
    private val environment: CapEnvironment,
    private val api: CapApi,
    private val cache: SnapshotCache,
    private val images: ImageLoader,
    private val userId: () -> String?,
    private val takenHere: suspend (capId: String) -> Bitmap?,
    private val wanted: () -> Int,
) {
    private val foldered = FolderedCaps(api, cache)
    private val loading = Mutex()
    private var published: Pair<String, String>? = null

    @Volatile
    var shown: List<LatestCap>? = null
        private set

    val signedIn: Boolean
        get() = userId() != null

    suspend fun restore() = loading.withLock {
        val user = userId()
        if (user == null) {
            shown = emptyList()
        } else if ((shown?.size ?: 0) < wanted()) {
            show(cache.read(CapsPage.serializer(), user, KEY) ?: fromLibrary(user), user)
        }
    }

    suspend fun followLibrary() = loading.withLock {
        val user = userId() ?: return@withLock
        val library = fromLibrary(user) ?: return@withLock
        val inFolders = foldered.newest(user, library.folders)
        keep(library, inFolders, user)
        inFolders
            .groupBy { it.folderId }
            .values
            .take(FOLDERS)
            .flatMap { it.take(FOLDER_PEEKS) }
            .forEach(::keepPicture)
    }

    // The library shows a folder with its newest pictures in it, on a phone without a network too.
    private fun keepPicture(cap: CapSummary) {
        val url = SafeUrl.media(cap.thumbnailUrl, environment) ?: return
        if (images.diskCache?.openSnapshot(cap.thumbnailKey)?.use { true } == true) return
        images.enqueue(
            ImageRequest.Builder(context)
                .data(url)
                .diskCacheKey(cap.thumbnailKey)
                .memoryCachePolicy(CachePolicy.DISABLED)
                .size(THUMBNAIL)
                .build()
        )
    }

    suspend fun refresh() = loading.withLock {
        val user = userId() ?: return@withLock
        val page =
            try {
                api.listCaps(limit = COUNT)
            } catch (_: CapApiException) {
                return@withLock
            } catch (_: IOException) {
                return@withLock
            }
        keep(page, foldered.newest(user, page.folders), user)
    }

    suspend fun pictured(count: Int): List<LatestCap> = loading.withLock {
        val user = userId() ?: return@withLock emptyList()
        val ready = shown.orEmpty()
        if (ready.size >= count) return@withLock ready.take(count)
        val page = cache.read(CapsPage.serializer(), user, KEY) ?: fromLibrary(user)
        page?.caps.orEmpty().take(count).map { LatestCap(it, picture(it)) }
    }

    suspend fun forget() = loading.withLock {
        shown = null
        published = null
        forgetShortcuts(context)
    }

    private suspend fun keep(page: CapsPage, inFolders: List<CapSummary>, user: String) {
        val newest =
            (page.caps + inFolders).distinctBy { it.id }.sortedByDescending { it.createdAt }
        val short = page.copy(folders = emptyList(), caps = newest.take(COUNT))
        cache.write(CapsPage.serializer(), short, user, KEY)
        show(short, user)
        short.caps.firstOrNull()?.let { publish(it) }
    }

    private suspend fun publish(cap: CapSummary) {
        val now = cap.id to cap.title + cap.thumbnailKey
        if (published == now) return
        publishLatestCap(context, cap, cover(cap))
        published = now
    }

    private suspend fun fromLibrary(user: String): CapsPage? {
        val bootstrap =
            cache.read(Bootstrap.serializer(), user, SessionModel.BOOTSTRAP_KEY) ?: return null
        val organization = bootstrap.activeOrganizationId ?: bootstrap.user.activeOrganizationId
        return cache.read(
            CapsPage.serializer(),
            user,
            LibraryKey(organization, LibraryScope.Personal, null).cacheKey,
        )
    }

    private suspend fun show(page: CapsPage?, user: String) {
        val before = shown.orEmpty().associateBy { it.cap.id }
        val next = coroutineScope {
            page
                ?.caps
                .orEmpty()
                .take(wanted())
                .map { cap ->
                    async {
                        val known = before[cap.id]
                        if (known?.picture != null && known.cap.thumbnailKey == cap.thumbnailKey) {
                            LatestCap(cap, known.picture)
                        } else {
                            LatestCap(cap, picture(cap))
                        }
                    }
                }
                .awaitAll()
        }
        if (userId() == user) shown = next
    }

    private suspend fun picture(cap: CapSummary): Bitmap? {
        val density = context.resources.displayMetrics.density
        return cover(cap)
            ?.rounded(
                (WIDTH_DP * density).roundToInt(),
                (HEIGHT_DP * density).roundToInt(),
                RADIUS_DP * density,
                density,
            )
    }

    private suspend fun cover(cap: CapSummary): Bitmap? = served(cap) ?: takenHere(cap.id)

    private suspend fun served(cap: CapSummary): Bitmap? {
        val url = SafeUrl.media(cap.thumbnailUrl, environment) ?: return null
        val result =
            images.execute(
                ImageRequest.Builder(context)
                    .data(url)
                    .memoryCacheKey("${cap.thumbnailKey}@$THUMBNAIL")
                    .diskCacheKey(cap.thumbnailKey)
                    .size(THUMBNAIL)
                    .scale(Scale.FIT)
                    .allowHardware(false)
                    .build()
            )
        return (result as? SuccessResult)?.image?.toBitmap()
    }

    private val CapSummary.thumbnailKey: String
        get() = thumbnailCacheKey ?: "cap-thumbnail:$id:${updatedAt.toEpochMilli()}"

    private companion object {
        const val KEY = "latest-caps"
        const val COUNT = 5
        const val THUMBNAIL = 320
        const val FOLDERS = 8
        const val WIDTH_DP = 72
        const val HEIGHT_DP = 42
        const val RADIUS_DP = 9f
    }
}

private const val EDGE = 0x33808A9A

private fun Bitmap.rounded(width: Int, height: Int, radius: Float, density: Float): Bitmap {
    val scale = max(width.toFloat() / this.width, height.toFloat() / this.height)
    val shader = BitmapShader(this, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP)
    shader.setLocalMatrix(
        Matrix().apply {
            setScale(scale, scale)
            postTranslate((width - this@rounded.width * scale) / 2, 0f)
        }
    )
    val rounded = createBitmap(width, height)
    val canvas = Canvas(rounded)
    val edges = RectF(0f, 0f, width.toFloat(), height.toFloat())
    canvas.drawRoundRect(
        edges,
        radius,
        radius,
        Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply { this.shader = shader },
    )
    edges.inset(density / 2, density / 2)
    canvas.drawRoundRect(
        edges,
        radius - density / 2,
        radius - density / 2,
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = density
            color = EDGE
        },
    )
    return rounded
}
