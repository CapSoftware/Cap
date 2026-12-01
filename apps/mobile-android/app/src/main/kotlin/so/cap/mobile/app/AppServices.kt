package so.cap.mobile.app

import android.content.Context
import coil3.ImageLoader
import coil3.disk.DiskCache
import so.cap.kit.CapApi
import so.cap.kit.CapEnvironment

class AppVersion(val name: String, val build: Long)

class AppServices(context: Context, val environment: CapEnvironment) {
    val version: AppVersion =
        context.packageManager.getPackageInfo(context.packageName, 0).let {
            AppVersion(it.versionName ?: "1.0", it.longVersionCode)
        }

    val vault = CredentialVault(credentialStore(context, environment))

    val api =
        CapApi(
            environment = environment,
            userAgent = "Cap-Android/${version.name} (${version.build})",
            credentials = { vault.credentials },
        )

    val imageCache: DiskCache = imageDiskCache(context)

    val images: ImageLoader =
        imageLoader(
            context,
            imageHttpClient(ImageRequestInterceptor(environment) { vault.credentials?.apiKey }),
            imageCache,
        )
}
