package so.cap.mobile.features.cap

import android.app.Application
import android.view.accessibility.AccessibilityManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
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
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.CapApi
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.CommentKind
import so.cap.kit.PlaybackKind
import so.cap.kit.ResumePoint
import so.cap.kit.SafeUrl
import so.cap.kit.ShareTarget
import so.cap.mobile.Route
import so.cap.mobile.app.OutgoingCaps
import so.cap.mobile.app.PlaybackPreferences
import so.cap.mobile.app.SessionModel
import so.cap.mobile.features.edit.EditorModel
import so.cap.mobile.features.edit.EditorOutcome
import so.cap.mobile.features.edit.RemotePreview

class CapDetailModels(
    private val application: Application,
    private val api: CapApi,
    private val media: OkHttpClient,
    private val preferences: PlaybackPreferences,
    private val nowPlaying: NowPlaying,
    private val outgoing: OutgoingCaps,
) : ViewModel() {
    private class Entry(val model: CapDetailModel, val scope: CoroutineScope) {
        var player: CapPlayer? by mutableStateOf(null)
        var attaching: Job? = null
        var hasAutoplayed = false
    }

    private class EditorEntry(val model: EditorModel, val scope: CoroutineScope) {
        var preview: RemotePreview? by mutableStateOf(null)
    }

    private val engine = PlayerEngine(application, media)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var kept = emptySet<Route.Cap>()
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
        val model = CapDetailModel(target, api, media, session, scope, edits, outgoing)
        val entry = Entry(model, scope)
        entries[route] = entry
        attachPlayer(entry, target.startTime)
        scope.launch {
            var saving = false
            snapshotFlow { session.editSaves.progress(target.id) }
                .collect { progress ->
                    if (progress != null) model.showProgress(progress)
                    else if (saving) newVersion(route)
                    saving = progress != null
                }
        }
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
                        val wasPlaying = failed?.let { it.wantsToPlay || it.leftPlaying }
                        entry.player = null
                        failed?.let { old ->
                            nowPlaying.detach(old)
                            old.release()
                        }
                        val speed = preferences.speed()
                        val captions = preferences.captionsEnabled()
                        val cap = model.knownCap
                        val held =
                            model.held?.run {
                                if (session?.editSaves?.isUnsaved(model.id) == true) before
                                else after
                            }
                        val watched =
                            if (
                                held != null ||
                                    resumed != null ||
                                    start != null ||
                                    model.target.commentId != null
                            )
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
                                    duration = model.length,
                                    artwork = SafeUrl.media(cap?.thumbnailUrl, api.environment),
                                ),
                                speed,
                                captions,
                                preferences,
                                start = held ?: resumed ?: start ?: watched,
                                resumedAt = watched,
                                autoplay = wasPlaying ?: shouldAutoplay(entry),
                                aspect = failed?.videoAspect,
                                onAnnounced = { nowPlaying.attach(application, it) },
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

    /** The page takes over from the editor with the picture that was on screen there. */
    fun edited(route: Route.Cap, outcome: EditorOutcome) {
        val editor = editors[route.id]
        val picture = editor?.preview?.still
        entries[route]?.model?.held = picture?.let {
            val timeline = editor.model.timeline
            val at = editor.model.outputTime
            HeldFrame(
                it,
                after =
                    at.coerceAtMost(timeline.outputDuration - LAST_PICTURE)
                        .coerceAtLeast(0.0)
                        .takeIf { outcome == EditorOutcome.Saved },
                before =
                    timeline
                        .sourceTime(at)
                        .coerceAtMost(timeline.sourceDuration - LAST_PICTURE)
                        .coerceAtLeast(0.0),
            )
        }
        newVersion(route)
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
        val session = checkNotNull(session)
        val viewer = entries.entries.lastOrNull { it.key.id == id.rawValue }?.value
        val page = viewer?.model
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val model =
            EditorModel(
                id,
                title,
                state,
                api,
                scope,
                source =
                    page?.mediaUrl?.takeIf {
                        page.mediaKind == PlaybackKind.MP4 && !page.playsOwnFilm
                    },
                start = viewer?.player?.currentTime ?: 0.0,
                draft = session.editSaves.takeUnsaved(id, state.duration),
                length = viewer?.player?.mediaDuration,
                comments = { page.times(CommentKind.TEXT) },
                reactions = { page.times(CommentKind.EMOJI) },
                onAccepted = { request, before -> session.editSaves.accepted(id, request, before) },
            )
        val entry = EditorEntry(model, scope)
        editors[id.rawValue] = entry
        scope.launch {
            snapshotFlow { model.source }
                .collect { url ->
                    entry.preview?.release()
                    entry.preview = null
                    model.preview = null
                    if (url == null) return@collect
                    val duration = model.timeline.sourceDuration
                    val version = page?.mediaVersion?.takeIf { url == page.mediaUrl }
                    val preview =
                        RemotePreview(application, media, url, id.rawValue, duration, model) {
                            version?.let { WatchedCache.kept(application, id.rawValue, it) }
                        }
                    entry.preview = preview
                    model.preview = preview
                }
        }
        return model
    }

    private fun CapDetailModel?.times(kind: CommentKind): List<Double> =
        this?.detail?.comments.orEmpty().filter { it.type == kind }.mapNotNull { it.timestamp }

    fun editorPreview(id: CapId): RemotePreview? = editors[id.rawValue]?.preview

    /** Keeps the picture the page is on, so the editor opens on it, and then goes [on]. */
    fun beforeEditing(route: Route.Cap, on: () -> Unit) {
        val entry = entries[route]
        val player = entry?.player
        if (player?.hasFrame != true) return on()
        player.screen.copy(player.videoAspect) {
            entry.model.leftOn = it?.asImageBitmap()
            on()
        }
    }

    fun leftOn(id: CapId): ImageBitmap? =
        entries.entries.lastOrNull { it.key.id == id.rawValue }?.value?.model?.leftOn

    /** The Cap the editor was opened from, for its picture until the first frame is there. */
    fun editorCap(id: CapId): CapSummary? =
        entries.entries.lastOrNull { it.key.id == id.rawValue }?.value?.model?.detail?.cap

    fun keepEditors(ids: Collection<String>) {
        val gone = editors.keys - ids.toSet()
        gone.forEach { id ->
            editors.remove(id)?.let { entry ->
                entry.scope.cancel()
                entry.model.preview = null
                entry.preview?.release()
            }
            entries.filterKeys { it.id == id }.values.forEach { it.model.leftOn = null }
        }
    }

    fun keep(routes: Collection<Route.Cap>) {
        kept = routes.toSet()
        (entries.keys - kept).forEach(::forget)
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

        /** No picture may follow a time this close to the end. */
        const val LAST_PICTURE = 0.1
    }
}
