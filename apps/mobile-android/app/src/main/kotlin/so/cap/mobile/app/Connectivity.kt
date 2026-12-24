package so.cap.mobile.app

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import so.cap.mobile.CapApplication

/** What the phone is connected to. A network that leads nowhere still counts as [online]. */
data class PhoneNetwork(val online: Boolean, val metered: Boolean)

/**
 * The one listener Cap has for the network. Android allows an app a hundred and stops it at the
 * next, and up to Android 10 every piece of work that waits for a network takes one as well.
 */
class Connectivity(context: Context) {
    private val now: MutableStateFlow<PhoneNetwork>
    val network: StateFlow<PhoneNetwork>

    init {
        val manager = context.getSystemService(ConnectivityManager::class.java)
        now = MutableStateFlow(manager.getNetworkCapabilities(manager.activeNetwork).network())
        network = now.asStateFlow()
        manager.registerDefaultNetworkCallback(
            object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(
                    network: Network,
                    capabilities: NetworkCapabilities,
                ) {
                    now.value = capabilities.network()
                }

                override fun onLost(network: Network) {
                    now.value = null.network()
                }
            }
        )
    }

    private fun NetworkCapabilities?.network() =
        PhoneNetwork(
            online = this?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) == true,
            metered = this?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) != true,
        )
}

internal val Context.network: StateFlow<PhoneNetwork>
    get() = (applicationContext as CapApplication).connectivity.network

/** Whether the phone has a network at all. */
internal fun Context.online(): Flow<Boolean> = network.map { it.online }.distinctUntilChanged()
