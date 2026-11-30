package so.cap.mobile.app

import android.content.Context
import coil3.ImageLoader
import so.cap.kit.CapEnvironment

class AppServices(context: Context) {
    val environment: CapEnvironment = CapEnvironment.PRODUCTION

    val images: ImageLoader =
        imageLoader(context, imageHttpClient(ImageRequestInterceptor(environment) { null }))
}
