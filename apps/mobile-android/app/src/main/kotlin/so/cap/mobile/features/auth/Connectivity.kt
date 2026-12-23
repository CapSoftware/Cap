package so.cap.mobile.features.auth

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.distinctUntilChanged

/** Whether the phone has a network at all. A network that leads nowhere still counts. */
internal fun Context.online(): Flow<Boolean> =
    callbackFlow {
            val connectivity = getSystemService(ConnectivityManager::class.java)
            val callback =
                object : ConnectivityManager.NetworkCallback() {
                    override fun onCapabilitiesChanged(
                        network: Network,
                        capabilities: NetworkCapabilities,
                    ) {
                        trySend(capabilities.leadsOutside())
                    }

                    override fun onLost(network: Network) {
                        trySend(false)
                    }
                }
            val current = connectivity.getNetworkCapabilities(connectivity.activeNetwork)
            trySend(current?.leadsOutside() == true)
            connectivity.registerDefaultNetworkCallback(callback)
            awaitClose { connectivity.unregisterNetworkCallback(callback) }
        }
        .distinctUntilChanged()

private fun NetworkCapabilities.leadsOutside() =
    hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
