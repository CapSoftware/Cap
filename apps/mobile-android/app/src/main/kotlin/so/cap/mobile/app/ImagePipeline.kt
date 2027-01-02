package so.cap.mobile.app

import android.content.Context
import coil3.ImageLoader
import coil3.disk.DiskCache
import coil3.memory.MemoryCache
import coil3.network.okhttp.OkHttpNetworkFetcherFactory
import java.io.IOException
import java.util.concurrent.TimeUnit
import okhttp3.Dispatcher
import okhttp3.Interceptor
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.ResponseBody.Companion.asResponseBody
import okio.Buffer
import okio.ForwardingSource
import okio.Path.Companion.toOkioPath
import okio.buffer
import so.cap.kit.CapEnvironment

class ImageRequestInterceptor(
    private val environment: CapEnvironment,
    private val maxDownloadBytes: Long = MAX_DOWNLOAD_BYTES,
    private val headers: (String) -> Map<String, String>,
) : Interceptor {
    override fun intercept(chain: Interceptor.Chain): Response {
        val request = chain.request()
        val sameOrigin = environment.isSameOrigin(request.url.toString())
        if (!sameOrigin && !request.isHttps) {
            throw IOException("Refused an image request to an insecure host")
        }
        val builder = request.newBuilder().header("Accept", "image/*")
        if (sameOrigin) {
            headers(request.url.toString()).forEach(builder::header)
        } else {
            PRIVATE_HEADERS.forEach(builder::removeHeader)
        }
        return chain.proceed(builder.build())
    }

    fun limited(response: Response): Response {
        val body = response.body
        if (body.contentLength() > maxDownloadBytes) {
            response.close()
            throw IOException("Image is larger than $maxDownloadBytes bytes")
        }
        val limited =
            object : ForwardingSource(body.source()) {
                private var received = 0L

                override fun read(sink: Buffer, byteCount: Long): Long {
                    val read = super.read(sink, byteCount)
                    if (read > 0) received += read
                    if (received > maxDownloadBytes) {
                        throw IOException("Image is larger than $maxDownloadBytes bytes")
                    }
                    return read
                }
            }
        return response
            .newBuilder()
            .body(limited.buffer().asResponseBody(body.contentType(), body.contentLength()))
            .build()
    }

    companion object {
        const val MAX_DOWNLOAD_BYTES = 25L * 1024 * 1024
        val PRIVATE_HEADERS = listOf("Authorization", "X-Cap-Video-Access")
    }
}

fun imageHttpClient(http: OkHttpClient, interceptor: ImageRequestInterceptor): OkHttpClient =
    http
        .newBuilder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(20, TimeUnit.SECONDS)
        .dispatcher(Dispatcher().apply { maxRequestsPerHost = 8 })
        // The size limit is applied out here because a network interceptor sees a gzip body
        // before OkHttp expands it, so a small compressed body could carry a huge image past it.
        .addInterceptor { chain -> interceptor.limited(chain.proceed(chain.request())) }
        .addNetworkInterceptor(interceptor)
        .build()

fun imageDiskCache(context: Context): DiskCache =
    DiskCache.Builder()
        .directory(context.cacheDir.resolve("so.cap.mobile.images").toOkioPath())
        .maxSizeBytes(150L * 1024 * 1024)
        .build()

fun imageLoader(
    context: Context,
    client: Lazy<OkHttpClient>,
    diskCache: DiskCache,
): ImageLoader =
    ImageLoader.Builder(context)
        .components { add(OkHttpNetworkFetcherFactory(callFactory = client::value)) }
        .memoryCache { MemoryCache.Builder().maxSizeBytes(96L * 1024 * 1024).build() }
        .diskCache(diskCache)
        .build()
