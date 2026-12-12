package so.cap.mobile.features.cap

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.lifecycle.ViewModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.CapApi
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.ShareTarget
import so.cap.mobile.Route
import so.cap.mobile.app.PlaybackPreferences
import so.cap.mobile.app.SessionModel
import so.cap.mobile.features.edit.EditorModel
import so.cap.mobile.features.edit.EditorPreview

class CapDetailModels(
    private val application: Application,
    private val api: CapApi,
    private val media: OkHttpClient,
    private val preferences: PlaybackPreferences,
    private val nowPlaying: NowPlaying,
) : ViewModel() {
    private class Entry(val model: CapDetailModel, val scope: CoroutineScope) {
        var player: CapPlayer? by mutableStateOf(null)
        var attaching: Job? = null
    }

    private class EditorEntry(val model: EditorModel, val scope: CoroutineScope) {
        var preview: EditorPreview? by mutableStateOf(null)
    }

    private var session: SessionModel? = null
    private val entries = mutableMapOf<Route.Cap, Entry>()
    private val commentEdits = mutableMapOf<String, CommentEdits>()

    private val editors = mutableMapOf<String, EditorEntry>()

    fun model(route: Route.Cap, session: SessionModel): CapDetailModel {
        if (session !== this.session) {
            keep(emptyList())
            commentEdits.clear()
            this.session = session
            session.onEnd {
                if (this.session !== session) return@onEnd
                keep(emptyList())
                commentEdits.clear()
                this.session = null
            }
        }
        entries[route]?.let { entry ->
            if (entry.attaching == null) reloadPlayer(entry, route.startTime)
            return entry.model
        }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val target =
            ShareTarget(checkNotNull(CapId.parse(route.id)), route.startTime, route.commentId)
        val edits = commentEdits.getOrPut(route.id) { CommentEdits() }
        val model = CapDetailModel(target, api, media, session, scope, edits)
        val entry = Entry(model, scope)
        entries[route] = entry
        attachPlayer(entry, target.startTime)
        return model
    }

    private fun attachPlayer(entry: Entry, start: Double?) {
        val model = entry.model
        entry.attaching =
            entry.scope.launch {
                snapshotFlow { model.playbackAttempt }
                    .filter { it > 0 }
                    .collectLatest {
                        val url = model.mediaUrl ?: return@collectLatest
                        val failed = entry.player
                        entry.player = null
                        failed?.let { old ->
                            nowPlaying.detach(old)
                            old.release()
                        }
                        val speed = preferences.speed()
                        val captions = preferences.captionsEnabled()
                        val cap = model.detail?.cap
                        val player =
                            CapPlayer(
                                application,
                                media,
                                url,
                                model.mediaKind,
                                speed,
                                captions,
                                preferences,
                                title = cap?.title ?: "Cap",
                                artist = cap?.ownerName?.ifEmpty { null },
                                knownDuration = cap?.durationSeconds,
                                pendingStart = failed?.currentTime?.takeIf { it > 0 } ?: start,
                                onFailed = model::reportPlaybackFailure,
                            )
                        entry.player = player
                        nowPlaying.attach(application, player)
                        snapshotFlow { player.isPlaying }.first { it }
                        model.playbackStarted()
                    }
            }
    }

    fun newVersion(route: Route.Cap) {
        for ((key, entry) in entries) {
            if (key.id != route.id) continue
            entry.attaching?.cancel()
            entry.attaching = null
            entry.player?.let { player ->
                nowPlaying.detach(player)
                player.release()
            }
            entry.player = null
        }
        entries[route]?.let { reloadPlayer(it, start = null) }
    }

    private fun reloadPlayer(entry: Entry, start: Double?) {
        entry.model.prepareForNewVersion()
        attachPlayer(entry, start)
    }

    fun player(route: Route.Cap): CapPlayer? = entries[route]?.player

    fun editor(id: CapId, title: String, state: CapEditState): EditorModel {
        editors[id.rawValue]?.let {
            return it.model
        }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val model = EditorModel(id, title, state, api, scope)
        val entry = EditorEntry(model, scope)
        editors[id.rawValue] = entry
        scope.launch {
            val url = snapshotFlow { model.source }.filterNotNull().first()
            val preview = EditorPreview(application, media, url, model, model.state.duration)
            entry.preview = preview
            model.preview = preview
        }
        return model
    }

    fun editorPreview(id: CapId): EditorPreview? = editors[id.rawValue]?.preview

    fun keepEditors(ids: Collection<String>) {
        val gone = editors.keys - ids.toSet()
        gone.forEach { id ->
            editors.remove(id)?.let { entry ->
                entry.scope.cancel()
                entry.model.preview = null
                entry.preview?.release()
            }
        }
    }

    fun keep(routes: Collection<Route.Cap>) {
        val gone = entries.keys - routes.toSet()
        gone.forEach { route ->
            entries.remove(route)?.let { entry ->
                entry.scope.cancel()
                entry.player?.let { player ->
                    nowPlaying.detach(player)
                    player.release()
                }
            }
        }
    }

    override fun onCleared() {
        keep(emptyList())
        keepEditors(emptyList())
    }
}
