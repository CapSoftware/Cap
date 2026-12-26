package so.cap.mobile

import android.app.Application
import so.cap.kit.CapEnvironment
import so.cap.mobile.app.AppServices
import so.cap.mobile.app.imageDiskCache

open class CapApplication : Application() {
    private val imageCache by lazy { imageDiskCache(this) }
    private var provider = lazy { AppServices(this, CapEnvironment.PRODUCTION, imageCache) }

    val services: AppServices
        get() = provider.value

    protected fun pointAt(environment: CapEnvironment) {
        if (provider.isInitialized() && services.environment == environment) return
        provider = lazy { AppServices(this, environment, imageCache) }
    }
}
