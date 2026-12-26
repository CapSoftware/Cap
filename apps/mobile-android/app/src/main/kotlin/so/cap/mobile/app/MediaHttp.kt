package so.cap.mobile.app

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runInterruptible
import okhttp3.Dispatcher
import okhttp3.Interceptor
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import so.cap.kit.CapEnvironment

class MediaRequestInterceptor(
    private val environment: CapEnvironment,
    private val headers: (String) -> Map<String, String>,
) : Interceptor {
    override fun intercept(chain: Interceptor.Chain): Response {
        val request = chain.request()
        val sameOrigin = environment.isSameOrigin(request.url.toString())
        if (!sameOrigin && !request.isHttps) {
            throw IOException("Refused a media request to an insecure host")
        }
        val builder = request.newBuilder()
        if (sameOrigin) {
            headers(request.url.toString()).forEach(builder::header)
        } else {
            ImageRequestInterceptor.PRIVATE_HEADERS.forEach(builder::removeHeader)
        }
        return chain.proceed(builder.build())
    }
}

fun mediaHttpClient(http: OkHttpClient, interceptor: MediaRequestInterceptor): OkHttpClient =
    http
        .newBuilder()
        .dispatcher(Dispatcher())
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(30, TimeUnit.SECONDS)
        .addNetworkInterceptor(interceptor)
        .build()

suspend fun OkHttpClient.text(url: String, maxBytes: Long = 4L * 1024 * 1024): String =
    runInterruptible(Dispatchers.IO) {
        val request =
            Request.Builder().url(url).header("Accept", "text/vtt, text/plain, */*").build()
        newCall(request).execute().use { response ->
            if (!response.isSuccessful) throw IOException("HTTP ${response.code}")
            val source = response.body.source()
            if (source.request(maxBytes + 1)) throw IOException("Response is too large")
            source.buffer.readUtf8()
        }
    }
