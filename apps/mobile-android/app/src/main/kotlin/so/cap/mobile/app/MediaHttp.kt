package so.cap.mobile.app

import java.io.IOException
import java.util.concurrent.TimeUnit
import okhttp3.Interceptor
import okhttp3.OkHttpClient
import okhttp3.Response
import so.cap.kit.CapEnvironment

class MediaRequestInterceptor(
    private val environment: CapEnvironment,
    private val apiKey: () -> String?,
) : Interceptor {
    override fun intercept(chain: Interceptor.Chain): Response {
        val request = chain.request()
        val sameOrigin = environment.isSameOrigin(request.url.toString())
        if (!sameOrigin && !request.isHttps) {
            throw IOException("Refused a media request to an insecure host")
        }
        val builder = request.newBuilder()
        if (sameOrigin) {
            apiKey()?.let { builder.header("Authorization", "Bearer $it") }
        } else {
            ImageRequestInterceptor.PRIVATE_HEADERS.forEach(builder::removeHeader)
        }
        return chain.proceed(builder.build())
    }
}

fun mediaHttpClient(interceptor: MediaRequestInterceptor): OkHttpClient =
    OkHttpClient.Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        .readTimeout(30, TimeUnit.SECONDS)
        .addNetworkInterceptor(interceptor)
        .build()
