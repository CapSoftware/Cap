package so.cap.mobile.features.cap

import androidx.lifecycle.ViewModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import so.cap.kit.CapApi
import so.cap.kit.CapId
import so.cap.kit.ShareTarget
import so.cap.mobile.Route
import so.cap.mobile.app.SessionModel

class CapDetailModels(private val api: CapApi) : ViewModel() {
    private class Entry(val model: CapDetailModel, val scope: CoroutineScope)

    private var session: SessionModel? = null
    private val entries = mutableMapOf<Route.Cap, Entry>()

    fun model(route: Route.Cap, session: SessionModel): CapDetailModel {
        if (session !== this.session) {
            keep(emptyList())
            this.session = session
        }
        entries[route]?.let {
            return it.model
        }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val target = ShareTarget(checkNotNull(CapId.parse(route.id)))
        val model = CapDetailModel(target, api, session, scope)
        entries[route] = Entry(model, scope)
        return model
    }

    fun keep(routes: Collection<Route.Cap>) {
        val gone = entries.keys - routes.toSet()
        gone.forEach { route -> entries.remove(route)?.scope?.cancel() }
    }

    override fun onCleared() {
        keep(emptyList())
    }
}
