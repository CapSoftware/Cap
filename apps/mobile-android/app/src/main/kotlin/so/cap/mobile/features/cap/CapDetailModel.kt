package so.cap.mobile.features.cap

import androidx.annotation.StringRes
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import java.time.Instant
import java.util.UUID
import kotlin.random.Random
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.CapAccessStatus
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapComment
import so.cap.kit.CapDetail
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.CapViewer
import so.cap.kit.CommentAuthor
import so.cap.kit.CommentKind
import so.cap.kit.CommentThread
import so.cap.kit.CommentThreads
import so.cap.kit.PlaybackKind
import so.cap.kit.SafeUrl
import so.cap.kit.ShareTarget
import so.cap.kit.TimelineMarker
import so.cap.kit.TranscriptCue
import so.cap.kit.TranscriptionStatus
import so.cap.kit.WebVtt
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.app.text
import so.cap.mobile.designsystem.CapIcons

class CapDetailModel(
    val target: ShareTarget,
    private val api: CapApi,
    private val media: OkHttpClient,
    private val session: SessionModel,
    private val scope: CoroutineScope,
    private val edits: CommentEdits = CommentEdits(),
) {
    init {
        edits.pages += this
        scope.coroutineContext[Job]?.invokeOnCompletion { edits.pages -= this }
    }

    sealed interface Content {
        data object Loading : Content

        data class Loaded(val detail: CapDetail) : Content

        data object Locked : Content

        data object Restricted : Content

        data class Unavailable(val error: CapApiError) : Content
    }

    sealed interface Transcript {
        data object Idle : Transcript

        data object Loading : Transcript

        data class Loaded(val cues: List<TranscriptCue>) : Transcript

        data class Unavailable(@StringRes val message: Int) : Transcript
    }

    enum class Section(@StringRes val title: Int) {
        Comments(R.string.cap_section_comments),
        Summary(R.string.cap_section_summary),
        Transcript(R.string.cap_section_transcript),
    }

    data class ReactionBurst(val id: Long, val emoji: String, val lane: Double)

    data class ReactionCount(val emoji: String, val count: Int, val firstTime: Double?)

    enum class CommentOrder(@StringRes val title: Int) {
        Oldest(R.string.comments_order_oldest),
        Newest(R.string.comments_order_newest),
        Video(R.string.comments_order_video),
    }

    val id: CapId
        get() = target.id

    val preview: CapSummary? = session.knownCap(target.id.rawValue)

    val knownCap: CapSummary?
        get() = detail?.cap ?: preview

    var content: Content by mutableStateOf(Content.Loading)
        private set

    var mediaUrl: String? by mutableStateOf(null)
        private set

    internal var mediaVersion: Long? = null
        private set

    var mediaKind by mutableStateOf(PlaybackKind.MP4)
        private set

    var playbackAttempt by mutableIntStateOf(0)
        private set

    var playbackFailed by mutableStateOf(false)
        private set

    var transcript: Transcript by mutableStateOf(Transcript.Idle)
        private set

    var isUnlocking by mutableStateOf(false)
        private set

    var unlockError: CapApiError? by mutableStateOf(null)
        private set

    var section by mutableStateOf(Section.Comments)

    var commentOrder by mutableStateOf(CommentOrder.Oldest)

    val threads: List<CommentThread> by derivedStateOf {
        CommentThreads.build(detail?.comments.orEmpty())
    }

    val threadedCommentCount: Int by derivedStateOf { threads.sumOf { 1 + it.replies.size } }

    var draft by mutableStateOf("")

    var composerTimestamp: Double? by mutableStateOf(null)

    var replyingTo: CapComment? by mutableStateOf(null)
        private set

    private data class CommentDraft(
        val text: String,
        val parent: CapComment?,
        val timestamp: Double?,
    )

    private val otherDrafts = mutableStateListOf<CommentDraft>()

    internal val hasOtherDraft: Boolean
        get() = otherDrafts.isNotEmpty()

    private val hasCurrentDraft: Boolean
        get() = draft.isNotEmpty() || replyingTo != null || composerTimestamp != null

    var highlightedCommentId: String? by mutableStateOf(target.commentId)

    var isSendingComment by mutableStateOf(false)
        private set

    var pendingCommentIds by mutableStateOf(emptySet<String>())
        private set

    var bursts by mutableStateOf(emptyList<ReactionBurst>())
        private set

    val reactionCounts: List<ReactionCount> by derivedStateOf {
        detail
            ?.comments
            .orEmpty()
            .filter { it.type == CommentKind.EMOJI }
            .groupBy { it.content }
            .map { (emoji, reactions) ->
                ReactionCount(
                    emoji,
                    reactions.size,
                    reactions.mapNotNull { it.timestamp }.minOrNull(),
                )
            }
            .sortedWith(compareByDescending<ReactionCount> { it.count }.thenBy { it.emoji })
    }

    private var burstCount = 0L
    private var lastBurst: TimeMark? = null

    var isOpeningEditor by mutableStateOf(false)
        private set

    var showsEditingProRequired by mutableStateOf(false)

    internal var poll: Job? = null
        private set

    private var awaitingNewVersion = false
    private var trackedView = false
    private var hasPlayback = false
    private var transcriptUrl: String? = null
    private var transcriptGeneration = 0
    private var loading: Job? = null

    val detail: CapDetail?
        get() = (content as? Content.Loaded)?.detail

    val management: CapManagement by lazy {
        CapManagement(this, api, media, session, session.scope)
    }

    internal fun capUpdated(change: (CapSummary) -> CapSummary) {
        if (!scope.isActive) return
        val current = detail ?: return
        edits.recordCapEdit()
        content = Content.Loaded(current.copy(cap = change(current.cap)))
    }

    val isOwner: Boolean
        get() = detail?.cap?.isOwned(session.credentials.userId) == true

    private val viewer: CapViewer
        get() = detail?.viewer ?: CapViewer()

    val commentsEnabled: Boolean
        get() = !viewer.settings.disableComments

    val reactionsEnabled: Boolean
        get() = !viewer.settings.disableReactions

    val isScreenshot: Boolean
        get() = viewer.isScreenshot

    val transcriptEnabled: Boolean
        get() = !viewer.settings.disableTranscript && !viewer.isScreenshot

    val summaryEnabled: Boolean
        get() =
            !(viewer.settings.disableSummary && viewer.settings.disableChapters) &&
                !viewer.isScreenshot

    val isGeneratingSummary: Boolean
        get() = detail?.isWaiting == true

    var sectionRevealRequests by mutableIntStateOf(0)
        private set

    val sections: List<Section>
        get() = buildList {
            if (commentsEnabled) add(Section.Comments)
            if (summaryEnabled) add(Section.Summary)
            if (transcriptEnabled) add(Section.Transcript)
        }

    fun requestSectionReveal() {
        sectionRevealRequests += 1
    }

    fun loadTranscript(): Job = scope.launch { loadTranscriptIfNeeded() }

    val currentSection: Section?
        get() = sections.let { available ->
            section.takeIf { it in available } ?: available.firstOrNull()
        }

    val orderedThreads: List<CommentThread>
        get() =
            when (commentOrder) {
                CommentOrder.Oldest -> threads
                CommentOrder.Newest -> threads.asReversed()
                CommentOrder.Video ->
                    threads.sortedWith(
                        compareBy(
                            { it.root.timestamp ?: Double.POSITIVE_INFINITY },
                            { it.root.createdAt },
                        )
                    )
            }

    val captions: List<TranscriptCue>?
        get() {
            if (detail?.viewer?.settings?.disableCaptions != false) return null
            return (transcript as? Transcript.Loaded)?.cues
        }

    fun load(): Job {
        loading
            ?.takeIf { it.isActive }
            ?.let {
                return it
            }
        return scope.launch { performLoad() }.also { loading = it }
    }

    private suspend fun performLoad() {
        if (content is Content.Loaded) return
        content = Content.Loading
        val asked = edits.count
        val early =
            preview
                ?.takeIf { it.isPlayable && mediaUrl == null }
                ?.let {
                    scope.launch { requestPlayback() }
                }
        val fresh =
            try {
                api.cap(id)
            } catch (failure: CapApiException) {
                early?.cancel()
                mediaUrl = null
                content =
                    if (failure.error == CapApiError.Forbidden) accessContent()
                    else Content.Unavailable(failure.error)
                return
            }
        apply(fresh, asked)
        early?.join()
        if (mediaUrl == null) {
            attachPlaybackIfNeeded(fresh)
        } else {
            playNewestVersion(fresh.cap)
            loadTranscriptIfNeeded()
        }
    }

    private val CapSummary.isPlayable: Boolean
        get() = upload == null && (durationSeconds ?: 0.0) > 0.0

    private fun playNewestVersion(cap: CapSummary) {
        val version = cap.updatedAt.toEpochMilli()
        if (mediaVersion == version) return
        mediaVersion = version
        playbackAttempt += 1
    }

    private suspend fun accessContent(): Content {
        val status =
            try {
                api.capAccess(id)
            } catch (_: CapApiException) {
                null
            }
        return if (status == CapAccessStatus.PASSWORD_REQUIRED) Content.Locked
        else Content.Restricted
    }

    private fun apply(fresh: CapDetail, asked: Int) {
        show(fresh, asked)
        startPollingIfNeeded(fresh)
    }

    private fun show(fresh: CapDetail, asked: Int) {
        val deleted = edits.deleted
        val served = fresh.comments.mapTo(HashSet()) { it.id }
        val pending = detail?.comments.orEmpty().filter { it.id in pendingCommentIds }
        val createdSince = edits.createdSince(asked, served)
        val comments =
            (fresh.comments + createdSince + pending).filter {
                it.id !in deleted && it.parentCommentId !in deleted
            }
        val local = detail?.cap
        val stale = local != null && edits.capEditedAt > asked
        val cap = if (stale) fresh.cap.keepingEdits(local) else fresh.cap
        content = Content.Loaded(fresh.copy(cap = cap, comments = comments))
        if (cap.isOwned(session.credentials.userId))
            session.capChanged(cap.id) { if (stale) fresh.cap.keepingEdits(it) else fresh.cap }
    }

    private fun startPollingIfNeeded(initial: CapDetail) {
        if (!initial.isWaiting) {
            poll?.cancel()
            poll = null
            return
        }
        if (poll != null) return
        poll =
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                var wait = POLL_FIRST
                repeat(POLL_ATTEMPTS) {
                    delay(wait)
                    wait = (wait * 2).coerceAtMost(POLL_LONGEST)
                    val asked = edits.count
                    val fresh =
                        try {
                            api.cap(id)
                        } catch (_: CapApiException) {
                            return@repeat
                        }
                    val attached = mediaUrl != null
                    val statusChanged = fresh.transcriptionStatus != detail?.transcriptionStatus
                    show(fresh, asked)
                    attachPlaybackIfNeeded(fresh)
                    if (
                        transcript is Transcript.Unavailable &&
                            (statusChanged ||
                                fresh.transcriptionStatus == TranscriptionStatus.COMPLETE)
                    ) {
                        refreshTranscript(fresh, attached)
                    }
                    if (!fresh.isWaiting) {
                        poll = null
                        return@launch
                    }
                }
                poll = null
            }
    }

    private val CapDetail.isWaiting: Boolean
        get() =
            cap.isProcessing ||
                transcriptionStatus == TranscriptionStatus.PROCESSING ||
                viewer.isGeneratingAi

    private suspend fun attachPlaybackIfNeeded(detail: CapDetail) {
        if (mediaUrl != null || detail.viewer.isScreenshot || detail.viewer.overShareLimit) return
        if (awaitingNewVersion) {
            if (detail.cap.isProcessing) return
            awaitingNewVersion = false
        }
        if (!requestPlayback()) playbackFailed = hasPlayback || !detail.cap.isProcessing
        loadTranscriptIfNeeded()
    }

    private suspend fun requestPlayback(): Boolean {
        val playback =
            try {
                api.playback(id)
            } catch (_: CapApiException) {
                return false
            }
        hasPlayback = true
        transcriptUrl = playback.transcriptUrl
        val url = SafeUrl.media(playback.url, api.environment) ?: return false
        mediaKind = playback.kind
        mediaVersion = knownCap?.updatedAt?.toEpochMilli()
        mediaUrl = url
        playbackFailed = false
        playbackAttempt += 1
        return true
    }

    suspend fun loadTranscriptIfNeeded() {
        val detail = detail
        if (transcript != Transcript.Idle || detail == null) return
        if (detail.viewer.overShareLimit) {
            transcript =
                Transcript.Unavailable(
                    if (isOwner) R.string.cap_over_share_limit_owner
                    else R.string.cap_over_share_limit
                )
            return
        }
        when (detail.transcriptionStatus) {
            TranscriptionStatus.PROCESSING ->
                transcript = Transcript.Unavailable(R.string.transcript_processing)
            TranscriptionStatus.NO_AUDIO ->
                transcript = Transcript.Unavailable(R.string.transcript_no_audio)
            TranscriptionStatus.ERROR ->
                transcript = Transcript.Unavailable(R.string.transcript_error)
            TranscriptionStatus.SKIPPED,
            TranscriptionStatus.COMPLETE,
            null -> {}
        }
        if (transcript != Transcript.Idle) return
        val url = SafeUrl.media(transcriptUrl, api.environment)
        if (url == null) {
            if (playbackFailed) {
                transcript = Transcript.Unavailable(R.string.transcript_failed)
            } else if (hasPlayback || detail.viewer.isScreenshot) {
                transcript = Transcript.Unavailable(R.string.transcript_missing)
            }
            return
        }
        transcript = Transcript.Loading
        val generation = transcriptGeneration
        val loaded =
            try {
                val cues = withContext(Dispatchers.Default) { WebVtt.parse(media.text(url)) }
                if (cues.isEmpty()) Transcript.Unavailable(R.string.transcript_empty)
                else Transcript.Loaded(cues)
            } catch (_: IOException) {
                Transcript.Unavailable(R.string.transcript_failed)
            }
        if (generation == transcriptGeneration) transcript = loaded
    }

    fun feedbackTimestamp(playbackTime: Double): Double? = playbackTime.takeIf {
        !viewer.isScreenshot && it > MIN_FEEDBACK_TIME
    }

    fun beginComposing(playbackTime: Double) {
        if (composerTimestamp == null) composerTimestamp = feedbackTimestamp(playbackTime)
    }

    var composerRequests by mutableIntStateOf(0)
        private set

    fun requestComposer() {
        if (!commentsEnabled) return
        section = Section.Comments
        composerRequests += 1
    }

    fun startReply(comment: CapComment) {
        replyingTo = comment
    }

    fun cancelReply() {
        replyingTo = null
    }

    internal fun switchDraft() {
        if (!hasOtherDraft || isSendingComment) return
        if (hasCurrentDraft) otherDrafts.add(CommentDraft(draft, replyingTo, composerTimestamp))
        restoreDraft(otherDrafts.removeAt(0))
    }

    private fun restoreDraft(saved: CommentDraft) {
        draft = saved.text
        replyingTo = saved.parent
        composerTimestamp = saved.timestamp
    }

    fun sendComment(): Job? {
        val detail = detail ?: return null
        val text = draft.trim().clippedToComment()
        if (!commentsEnabled || text.isEmpty() || isSendingComment) return null
        isSendingComment = true
        val parent = replyingTo
        val timestamp = if (parent == null) composerTimestamp else null
        val placeholder = localComment(CommentKind.TEXT, text, timestamp, parent?.id)
        content = Content.Loaded(detail.copy(comments = detail.comments + placeholder))
        pendingCommentIds = pendingCommentIds + placeholder.id
        draft = ""
        replyingTo = null
        composerTimestamp = null
        return session.scope.launch {
            try {
                val created = api.createComment(id, text, timestamp, parent?.id)
                edits.recordCreated(created)
                edits.pages.toList().forEach { it.replaceLocal(placeholder.id, created) }
                if (scope.isActive) highlightedCommentId = created.id
            } catch (failure: CapApiException) {
                if (scope.isActive) {
                    removeLocal(placeholder.id)
                    val failed = CommentDraft(text, parent, timestamp)
                    if (hasCurrentDraft) otherDrafts.add(failed) else restoreDraft(failed)
                }
                session.toasts.show(failure.error)
            } finally {
                isSendingComment = false
            }
        }
    }

    fun react(emoji: String, playbackTime: Double): Job? {
        val detail = detail ?: return null
        if (!reactionsEnabled) return null
        burst(emoji)
        val placeholder =
            localComment(CommentKind.EMOJI, emoji, feedbackTimestamp(playbackTime), null)
        content = Content.Loaded(detail.copy(comments = detail.comments + placeholder))
        pendingCommentIds = pendingCommentIds + placeholder.id
        return session.scope.launch {
            try {
                val created = api.createReaction(id, emoji, placeholder.timestamp)
                edits.recordCreated(created)
                edits.pages.toList().forEach { it.replaceLocal(placeholder.id, created) }
            } catch (failure: CapApiException) {
                if (scope.isActive) removeLocal(placeholder.id)
                session.toasts.show(failure.error)
            }
        }
    }

    fun burst(emoji: String) {
        val last = lastBurst
        if (last != null && last.elapsedNow() <= BURST_GAP) return
        lastBurst = TimeSource.Monotonic.markNow()
        val added =
            ReactionBurst(burstCount++, emoji, Random.nextDouble(BURST_LANE_START, BURST_LANE_END))
        bursts = (bursts + added).takeLast(MAX_BURSTS)
    }

    fun finishBurst(id: Long) {
        bursts = bursts.filter { it.id != id }
    }

    fun reactionsPassed(previous: Double, current: Double, playing: Boolean) {
        val detail = detail ?: return
        val step = current - previous
        if (!playing || step <= 0 || step >= MAX_BURST_STEP || !reactionsEnabled) return
        detail.comments
            .asSequence()
            .filter { comment ->
                val time = comment.timestamp
                comment.type == CommentKind.EMOJI &&
                    time != null &&
                    time > previous &&
                    time <= current
            }
            .take(MAX_BURSTS_PER_STEP)
            .forEach { burst(it.content) }
    }

    fun markerSelected(marker: TimelineMarker) {
        if (!commentsEnabled) return
        val first =
            detail?.comments?.firstOrNull {
                it.type == CommentKind.TEXT && it.id in marker.commentIds
            } ?: return
        section = Section.Comments
        highlightedCommentId = first.id
    }

    fun isMine(comment: CapComment): Boolean = comment.author.id == session.credentials.userId

    fun deleteComment(comment: CapComment): Job? {
        if (detail == null) return null
        return session.scope.launch {
            try {
                api.deleteComment(comment.id)
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
                return@launch
            }
            edits.recordDeleted(comment.id)
            edits.pages.toList().forEach { it.removeDeleted(comment.id) }
            session.toasts.show("Comment deleted", CapIcons.Delete)
        }
    }

    private fun localComment(
        kind: CommentKind,
        text: String,
        timestamp: Double?,
        parentId: String?,
    ): CapComment {
        val user = session.bootstrap?.user
        val now = Instant.now()
        return CapComment(
            id = "local-${UUID.randomUUID()}",
            videoId = id.rawValue,
            type = kind,
            content = text,
            timestamp = timestamp,
            parentCommentId = parentId,
            createdAt = now,
            updatedAt = now,
            author = CommentAuthor(session.credentials.userId, user?.displayName, user?.imageUrl),
        )
    }

    private fun replaceLocal(localId: String, comment: CapComment) {
        if (comment.id in edits.deleted || comment.parentCommentId in edits.deleted) {
            removeLocal(localId)
            return
        }
        pendingCommentIds = pendingCommentIds - localId
        val detail = detail ?: return
        val others = detail.comments.filter { it.id != comment.id }
        val index = others.indexOfFirst { it.id == localId }
        val comments =
            if (index < 0) others + comment else others.toMutableList().also { it[index] = comment }
        content = Content.Loaded(detail.copy(comments = comments))
    }

    private fun removeDeleted(commentId: String) {
        val detail = detail ?: return
        content =
            Content.Loaded(
                detail.copy(
                    comments =
                        detail.comments.filter {
                            it.id != commentId && it.parentCommentId != commentId
                        }
                )
            )
    }

    private fun removeLocal(localId: String) {
        pendingCommentIds = pendingCommentIds - localId
        val detail = detail ?: return
        content =
            Content.Loaded(detail.copy(comments = detail.comments.filter { it.id != localId }))
    }

    fun unlock(password: String): Job? {
        val trimmed = password.trim()
        if (isUnlocking || trimmed.isEmpty()) return null
        isUnlocking = true
        unlockError = null
        return scope.launch {
            try {
                api.unlockCap(id, trimmed.take(CapManagement.MAX_PASSWORD))
                content = Content.Loading
                performLoad()
            } catch (failure: CapApiException) {
                unlockError = failure.error
            } finally {
                isUnlocking = false
            }
        }
    }

    fun playbackStarted(): Job? {
        if (trackedView || isOwner) return null
        trackedView = true
        return scope.launch {
            try {
                api.trackView(id, viewSession)
            } catch (_: CapApiException) {}
        }
    }

    fun openEditor(onAvailable: (CapEditState) -> Unit): Job? {
        if (isOpeningEditor) return null
        isOpeningEditor = true
        return scope.launch {
            try {
                val state = api.editState(id)
                when (state.status) {
                    CapEditState.Status.AVAILABLE -> onAvailable(state)
                    CapEditState.Status.PRO_REQUIRED -> showsEditingProRequired = true
                    CapEditState.Status.BUSY ->
                        session.toasts.show(
                            EDITING_BUSY,
                            icon = CapIcons.Clock,
                            style = Toast.Style.Info,
                        )
                    CapEditState.Status.NOT_EDITABLE ->
                        session.toasts.show(
                            "This Cap can't be edited until it has finished processing.",
                            icon = CapIcons.Clock,
                            style = Toast.Style.Info,
                        )
                }
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
            } finally {
                isOpeningEditor = false
            }
        }
    }

    fun reportPlaybackFailure() {
        playbackFailed = true
    }

    fun retry(): Job {
        content = Content.Loading
        return load()
    }

    fun prepareForNewVersion(): Job {
        mediaUrl = null
        playbackFailed = false
        awaitingNewVersion = true
        hasPlayback = false
        transcriptUrl = null
        transcriptGeneration += 1
        transcript = Transcript.Idle
        return refresh()
    }

    fun refresh(): Job = scope.launch {
        val asked = edits.count
        val fresh =
            try {
                api.cap(id)
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
                return@launch
            }
        if (playbackFailed) mediaUrl = null
        val attached = mediaUrl != null
        apply(fresh, asked)
        attachPlaybackIfNeeded(fresh)
        refreshTranscript(fresh, attached)
    }

    private suspend fun refreshTranscript(fresh: CapDetail, attached: Boolean) {
        if (
            attached &&
                transcriptUrl == null &&
                fresh.transcriptionStatus == TranscriptionStatus.COMPLETE
        ) {
            refetchTranscriptUrl()
        }
        if (transcript is Transcript.Unavailable) transcript = Transcript.Idle
        loadTranscriptIfNeeded()
    }

    private suspend fun refetchTranscriptUrl() {
        try {
            transcriptUrl = api.playback(id).transcriptUrl
        } catch (_: CapApiException) {}
    }

    private companion object {
        const val MIN_FEEDBACK_TIME = 0.5
        const val MAX_BURSTS = 12
        const val MAX_BURSTS_PER_STEP = 3
        const val MAX_BURST_STEP = 1.5
        const val BURST_LANE_START = 0.15
        const val BURST_LANE_END = 0.85
        val BURST_GAP = 80.milliseconds
        const val POLL_ATTEMPTS = 34
        val POLL_FIRST = 6.seconds
        val POLL_LONGEST = 30.seconds
        val viewSession: String by lazy {
            val alphabet = ('a'..'z') + ('A'..'Z') + ('0'..'9')
            String(CharArray(24) { alphabet.random() })
        }
    }
}

internal const val MAX_COMMENT = 2000

internal fun String.clippedToComment(): String {
    if (length <= MAX_COMMENT) return this
    return take(if (this[MAX_COMMENT - 1].isHighSurrogate()) MAX_COMMENT - 1 else MAX_COMMENT)
}

internal const val EDITING_BUSY =
    "An edit is already processing for this Cap. Try again when it's finished."

private fun CapSummary.keepingEdits(edited: CapSummary): CapSummary =
    copy(
        title = edited.title,
        isPublic = edited.isPublic,
        isProtected = edited.isProtected,
        linkAccess = edited.linkAccess,
        linkRestricted = edited.linkRestricted,
    )
