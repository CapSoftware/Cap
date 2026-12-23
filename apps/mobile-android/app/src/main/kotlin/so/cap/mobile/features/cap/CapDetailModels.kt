package so.cap.mobile.features.cap

import android.app.Application
import android.view.accessibility.AccessibilityManager
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.lifecycle.ViewModel
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.CapApi
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.ResumePoint
import so.cap.kit.SafeUrl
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
        var hasAutoplayed = false
    }

    private class EditorEntry(val model: EditorModel, val scope: CoroutineScope) {
        var preview: EditorPreview? by mutableStateOf(null)
    }

    private val engine = PlayerEngine(application, media)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var kept = emptySet<Route.Cap>()
    private val showing = mutableMapOf<Route.Cap, Int>()
    private var session: SessionModel? = null
    private val entries = mutableMapOf<Route.Cap, Entry>()
    private val commentEdits = mutableMapOf<String, CommentEdits>()

    private val editors = mutableMapOf<String, EditorEntry>()

    fun model(route: Route.Cap, session: SessionModel): CapDetailModel {
        if (session !== this.session) {
            forgetAll()
            commentEdits.clear()
            this.session = session
            session.onEnd {
                if (this.session !== session) return@onEnd
                forgetAll()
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

    /**
     * Starts loading a Cap as soon as a finger lands on it, so its video is ready when it opens.
     */
    fun prepare(route: Route.Cap, session: SessionModel) {
        if (route in entries) return
        model(route, session).load()
        scope.launch {
            delay(UNOPENED_FOR)
            if (route !in kept) forget(route)
        }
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
                        val resumed = failed?.currentTime?.takeIf { it > 0 }
                        val wasPlaying = failed?.wantsToPlay
                        entry.player = null
                        failed?.let { old ->
                            nowPlaying.detach(old)
                            old.release()
                        }
                        val speed = preferences.speed()
                        val captions = preferences.captionsEnabled()
                        val cap = model.knownCap
                        val watched =
                            if (resumed != null || start != null || model.target.commentId != null)
                                null
                            else
                                preferences.position(model.id.rawValue)?.let {
                                    ResumePoint.of(it, cap?.durationSeconds)
                                }
                        val player =
                            CapPlayer(
                                engine,
                                CapVideo(
                                    id = model.id.rawValue,
                                    url = url,
                                    kind = model.mediaKind,
                                    version = model.mediaVersion,
                                    title = cap?.title ?: "Cap",
                                    artist = cap?.ownerName?.ifEmpty { null },
                                    duration = cap?.durationSeconds,
                                    artwork = SafeUrl.media(cap?.thumbnailUrl, api.environment),
                                ),
                                speed,
                                captions,
                                preferences,
                                start = resumed ?: start ?: watched,
                                resumedAt = watched,
                                autoplay = wasPlaying ?: shouldAutoplay(entry),
                                aspect = failed?.videoAspect,
                                onPresented = { nowPlaying.attach(application, it) },
                                onFailed = model::reportPlaybackFailure,
                            )
                        entry.hasAutoplayed = true
                        entry.player = player
                        snapshotFlow { player.isPlaying }.first { it }
                        model.playbackStarted()
                    }
            }
    }

    private fun shouldAutoplay(entry: Entry): Boolean =
        !entry.hasAutoplayed &&
            entry.model.target.commentId == null &&
            !application
                .getSystemService(AccessibilityManager::class.java)
                .isTouchExplorationEnabled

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
        kept = routes.toSet()
        (entries.keys - kept - showing.keys).forEach(::forget)
    }

    // A page that is leaving keeps its video until it is gone, so the picture can travel back.
    @Composable
    fun Showing(route: Route.Cap) {
        DisposableEffect(route) {
            showing[route] = (showing[route] ?: 0) + 1
            onDispose {
                val left = checkNotNull(showing[route]) - 1
                if (left > 0) showing[route] = left else showing -= route
                if (left == 0 && route !in kept) forget(route)
            }
        }
    }

    private fun forgetAll() {
        kept = emptySet()
        entries.keys.toList().forEach(::forget)
    }

    private fun forget(route: Route.Cap) {
        entries.remove(route)?.let { entry ->
            entry.scope.cancel()
            entry.player?.let { player ->
                nowPlaying.detach(player)
                player.release()
            }
        }
    }

    override fun onCleared() {
        forgetAll()
        keepEditors(emptyList())
        scope.cancel()
        engine.close()
    }

    private companion object {
        val UNOPENED_FOR = 4.seconds
    }
}
