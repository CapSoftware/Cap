package so.cap.mobile.app

import android.content.Context
import coil3.ImageLoader
import coil3.disk.DiskCache
import so.cap.kit.CapEnvironment

class AppServices(context: Context, val environment: CapEnvironment) {
    val vault = CredentialVault(credentialStore(context, environment))

    val imageCache: DiskCache = imageDiskCache(context)

    val images: ImageLoader =
        imageLoader(
            context,
            imageHttpClient(ImageRequestInterceptor(environment) { vault.credentials?.apiKey }),
            imageCache,
        )
}
