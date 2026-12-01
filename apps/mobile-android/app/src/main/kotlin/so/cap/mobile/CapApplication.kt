package so.cap.mobile

import android.app.Application
import so.cap.kit.CapEnvironment
import so.cap.mobile.app.AppServices

class CapApplication : Application() {
    val services: AppServices by lazy { AppServices(this, CapEnvironment.PRODUCTION) }
}
