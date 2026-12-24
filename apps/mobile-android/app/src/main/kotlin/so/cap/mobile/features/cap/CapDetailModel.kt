package so.cap.mobile.features.cap

import android.graphics.Bitmap
import androidx.annotation.StringRes
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.graphics.ImageBitmap
import java.io.IOException
import java.time.Instant
import java.util.UUID
import kotlin.random.Random
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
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
import so.cap.kit.Discussion
import so.cap.kit.DiscussionRow
import so.cap.kit.PlaybackKind
import so.cap.kit.SafeUrl
import so.cap.kit.ShareTarget
import so.cap.kit.TimelineMarker
import so.cap.kit.TranscriptCue
import so.cap.kit.TranscriptText
import so.cap.kit.TranscriptionStatus
import so.cap.kit.UploadPhase
import so.cap.kit.UploadProgress
import so.cap.kit.WebVtt
import so.cap.kit.alone
import so.cap.mobile.R
import so.cap.mobile.app.OutgoingCap
import so.cap.mobile.app.OutgoingCaps
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.app.text
import so.cap.mobile.designsystem.CapIcons

class CapDetailModel(
    val target: ShareTarget,
    private val api: CapApi,
    private val media: OkHttpClient,
    private val session: SessionModel,
    private val scope: CoroutineScope,
    private val edits: CommentEdits = CommentEdits(),
    private val outgoing: OutgoingCaps? = null,
) {
    init {
        edits.pages += this
        scope.coroutineContext[Job]?.invokeOnCompletion {
            edits.pages -= this
            edits.unsent = currentDraft
            edits.failed += failedComments()
        }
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

        data class Loaded(val cues: List<TranscriptCue>, val text: TranscriptText) : Transcript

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

    val preview: CapSummary? = session.knownCap(target.id.rawValue) ?: leaving?.summary()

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

    /** The video is this phone's own, because the server doesn't have all of it yet. */
    val playsOwnFilm: Boolean
        get() = mediaUrl?.startsWith(ON_THIS_PHONE) == true

    private var ownFilmFailed = false
    private var hasWholePicture = false

    /** A frame from this phone, for a Cap the server has no picture of yet. */
    var ownPicture: Bitmap? by mutableStateOf(outgoing?.tile(id.rawValue))
        private set

    /** This Cap on its way from this phone, until all of it has arrived. */
    val leaving: OutgoingCap?
        get() = outgoing?.of(id.rawValue)?.takeIf { it.userId == session.credentials.userId }

    private fun OutgoingCap.summary() =
        CapSummary(
            id = target.id.rawValue,
            shareUrl = api.environment.shareUrl(target.id),
            title = title,
            createdAt = createdAt,
            updatedAt = createdAt,
            ownerId = userId,
            durationSeconds = durationSeconds,
            thumbnailUrl = null,
            thumbnailCacheKey = null,
            folderId = folderId,
            isPublic = true,
            upload =
                UploadProgress(
                    phase = UploadPhase.UPLOADING,
                    processingMessage = null,
                    processingError = null,
                ),
            ownedByCurrentUser = true,
        )

    val hasNetwork: Boolean
        get() = outgoing?.isOffline != true

    internal val length: Double?
        get() = knownCap?.durationSeconds ?: leaving?.durationSeconds

    var transcript: Transcript by mutableStateOf(Transcript.Idle)
        private set

    var isUnlocking by mutableStateOf(false)
        private set

    var unlockError: CapApiError? by mutableStateOf(null)
        private set

    var section by mutableStateOf(Section.Comments)

    var commentOrder by mutableStateOf(CommentOrder.Video)

    private var expandedThreads by mutableStateOf(emptySet<String>())

    val threads: List<CommentThread> by derivedStateOf {
        CommentThreads.build(detail?.comments.orEmpty())
    }

    val threadedCommentCount: Int by derivedStateOf { threads.sumOf { 1 + it.replies.size } }

    val composerText = TextFieldState()

    var draft: String
        get() = composerText.text.toString()
        set(value) = composerText.setTextAndPlaceCursorAtEnd(value)

    var composerTimestamp: Double? by mutableStateOf(null)

    var replyingTo: CapComment? by mutableStateOf(null)
        private set

    var editing: CapComment? by mutableStateOf(null)
        private set

    private var setAside: CommentDraft? = null

    internal val currentDraft: CommentDraft
        get() = CommentDraft(draft, replyingTo, composerTimestamp, editing)

    var highlightedCommentId: String? by mutableStateOf(target.commentId)

    enum class Delivery {
        Sending,
        Failed,
    }

    var deliveries by mutableStateOf(emptyMap<String, Delivery>())
        private set

    val pendingCommentIds: Set<String> by derivedStateOf {
        deliveries.filterValues { it == Delivery.Sending }.keys
    }

    private val replaced = mutableMapOf<String, CapComment>()

    private val rowKeys = mutableMapOf<String, String>()

    internal fun rowKey(commentId: String): String = rowKeys[commentId] ?: commentId

    var undoableCommentId: String? by mutableStateOf(null)
        private set

    private var reactionsOpen = false

    /** A reaction that couldn't be removed, for the open list of reactions to say. */
    var reactionProblem by mutableStateOf<CapApiError?>(null)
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

    internal val flights = ReactionFlightState()

    /** A reaction still in the air isn't on the timeline yet. */
    internal val timelineComments: List<CapComment> by derivedStateOf {
        val comments = detail?.comments.orEmpty()
        val flying = flights.flying
        if (flying.isEmpty()) comments else comments.filter { it.id !in flying }
    }

    val reactions: List<CapComment> by derivedStateOf {
        detail
            ?.comments
            .orEmpty()
            .filter { it.type == CommentKind.EMOJI }
            .sortedWith(compareBy({ it.timestamp ?: Double.POSITIVE_INFINITY }, { it.createdAt }))
    }

    val favouriteReaction: String by derivedStateOf {
        detail
            ?.comments
            .orEmpty()
            .filter { it.type == CommentKind.EMOJI && isMine(it) }
            .sortedBy { it.createdAt }
            .lastOrNull()
            ?.content ?: DEFAULT_REACTION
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

    /** What an edit was saved on, which stands for the video until the new one is there. */
    internal var held: HeldFrame? by mutableStateOf(null)

    /** What the video was on when the editor opened, which is what the editor opens on. */
    internal var leftOn: ImageBitmap? by mutableStateOf(null)

    /** An edit being saved from this phone, which the page doesn't have to ask the server about. */
    internal fun showProgress(upload: UploadProgress) {
        val current = detail ?: return
        content = Content.Loaded(current.copy(cap = current.cap.copy(upload = upload)))
    }

    val isOwner: Boolean
        get() = knownCap?.isOwned(session.credentials.userId) == true

    /** The server can't be reached, but the Cap is one this phone knows. */
    val isOutOfReach: Boolean
        get() = preview != null && isOffline

    val isOffline: Boolean
        get() = (content as? Content.Unavailable)?.error == CapApiError.Offline

    private val previewAlone = preview?.alone()

    /** What there is to show: the server's answer, or what this phone knows until there is one. */
    val known: CapDetail?
        get() = detail ?: previewAlone?.takeIf { isOutOfReach || playsOwnFilm }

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

    val orderedThreads: List<CommentThread> by derivedStateOf {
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
    }

    internal val discussion: List<DiscussionRow> by derivedStateOf {
        Discussion.rows(orderedThreads, expandedThreads)
    }

    internal val moments: List<CapComment> by derivedStateOf {
        if (isScreenshot) emptyList()
        else threads.map { it.root }.filter { it.timestamp != null }.sortedBy { it.timestamp }
    }

    fun expandThread(rootId: String) {
        expandedThreads = expandedThreads + rootId
    }

    internal fun revealRow(commentId: String): Int? {
        val thread =
            threads.firstOrNull { thread ->
                thread.id == commentId || thread.replies.any { it.id == commentId }
            } ?: return null
        val shown = discussion.indexOfFirst { it.key == commentId }
        if (shown >= 0) return shown
        expandThread(thread.id)
        return discussion.indexOfFirst { it.key == commentId }.takeIf { it >= 0 }
    }

    internal fun momentAt(time: Double): CapComment? =
        moments
            .lastOrNull { (it.timestamp ?: 0.0) <= time }
            ?.takeIf { time < (it.timestamp ?: 0.0) + MOMENT_SECONDS }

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
                ?.takeIf { mediaUrl == null }
                ?.let {
                    scope.launch { if (it.isPlayable) requestPlayback() else attachOwnFilm() }
                }
        scope.launch { findOwnPicture() }
        val fresh =
            try {
                fetch()
            } catch (failure: CapApiException) {
                early?.cancel()
                val staysHere = failure.error == CapApiError.Offline && attachOwnFilm()
                if (!staysHere) mediaUrl = null
                content =
                    if (failure.error == CapApiError.Forbidden) accessContent()
                    else Content.Unavailable(failure.error)
                return
            }
        apply(fresh, asked)
        scope.launch { findOwnPicture() }
        restoreFailedComments()
        early?.join()
        if (mediaUrl == null) {
            attachPlaybackIfNeeded(fresh)
        } else if (playsOwnFilm) {
            refreshTranscript(fresh, attached = true)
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

    private fun failedComments(): List<CapComment> =
        detail?.comments.orEmpty().filter {
            deliveries[it.id] == Delivery.Failed && it.id !in replaced
        }

    private fun restoreFailedComments() {
        val failed = edits.failed
        edits.failed = emptyList()
        failed.forEach(::addLocal)
        deliveries = deliveries + failed.associate { it.id to Delivery.Failed }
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

    /** While an edit of ours is being applied, an answer from before it doesn't say it is done. */
    private suspend fun fetch(): CapDetail {
        val fresh = api.cap(id)
        val editing = session.editSaves.progress(id) ?: return fresh
        val upload = fresh.cap.upload
        if (upload == null || !fresh.cap.isProcessing)
            return fresh.copy(cap = fresh.cap.copy(upload = editing))
        session.editSaves.heard(id, upload)
        return fresh
    }

    private fun apply(fresh: CapDetail, asked: Int) {
        show(fresh, asked)
        startPollingIfNeeded(fresh)
    }

    private fun show(fresh: CapDetail, asked: Int) {
        val deleted = edits.deleted
        val served = fresh.comments.mapTo(HashSet()) { it.id }
        val local = detail?.comments.orEmpty().filter { it.id in deliveries }
        val createdSince = edits.createdSince(asked, served)
        val comments =
            (fresh.comments.filter { it.id !in deliveries } + createdSince + local).filter {
                it.id !in deleted && it.parentCommentId !in deleted
            }
        val shown = detail?.cap
        val stale = shown != null && edits.capEditedAt > asked
        val cap = if (stale) fresh.cap.keepingEdits(shown) else fresh.cap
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
                var wait = if (awaitingNewVersion) POLL_MOVING else POLL_FIRST
                var attempts = POLL_ATTEMPTS
                while (attempts-- > 0) {
                    delay(wait)
                    wait = (wait * 2).coerceAtMost(POLL_LONGEST)
                    val asked = edits.count
                    val fresh =
                        try {
                            fetch()
                        } catch (_: CapApiException) {
                            continue
                        }
                    // A percentage on its way up is being watched, and says the end is coming.
                    if (fresh.cap.isProcessing && fresh.cap.upload != detail?.cap?.upload) {
                        wait = POLL_MOVING
                        attempts = POLL_ATTEMPTS
                    }
                    val attached = mediaUrl != null
                    val statusChanged = fresh.transcriptionStatus != detail?.transcriptionStatus
                    show(fresh, asked)
                    attachPlaybackIfNeeded(fresh)
                    if (
                        playsOwnFilm ||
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
        if (detail.cap.isProcessing && attachOwnFilm()) {
            loadTranscriptIfNeeded()
            return
        }
        if (!requestPlayback()) playbackFailed = hasPlayback || !detail.cap.isProcessing
        loadTranscriptIfNeeded()
    }

    private suspend fun attachOwnFilm(): Boolean {
        if (playsOwnFilm) return true
        if (!isOwner || ownFilmFailed) return false
        val film = outgoing?.film(id.rawValue) ?: return false
        mediaKind = film.kind
        mediaVersion = null
        mediaUrl = film.uri.toString()
        playbackFailed = false
        playbackAttempt += 1
        return true
    }

    private suspend fun findOwnPicture() {
        if (hasWholePicture || !isOwner || knownCap?.thumbnailUrl != null) return
        val whole = outgoing?.picture(id.rawValue, whole = true) ?: return
        hasWholePicture = true
        ownPicture = whole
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
                val source = media.text(url)
                withContext(Dispatchers.Default) {
                    val cues = WebVtt.parse(source)
                    if (cues.isEmpty()) Transcript.Unavailable(R.string.transcript_empty)
                    else Transcript.Loaded(cues, TranscriptText.of(cues, headings(detail)))
                }
            } catch (_: IOException) {
                Transcript.Unavailable(R.string.transcript_failed)
            }
        if (generation == transcriptGeneration) transcript = loaded
    }

    private fun headings(detail: CapDetail) =
        if (detail.viewer.settings.disableChapters) emptyList() else detail.chapters

    fun feedbackTimestamp(playbackTime: Double): Double? = playbackTime.takeIf {
        !viewer.isScreenshot && it > MIN_FEEDBACK_TIME
    }

    fun beginComposing(playbackTime: Double) {
        if (composerTimestamp == null) composerTimestamp = feedbackTimestamp(playbackTime)
    }

    var wantsComposer by mutableStateOf(false)

    var pinsComments by mutableStateOf(true)

    fun requestComposer() {
        if (!commentsEnabled) return
        section = Section.Comments
        wantsComposer = true
    }

    fun startReply(comment: CapComment) {
        cancelEditing()
        replyingTo = comment
        requestComposer()
    }

    fun cancelReply() {
        replyingTo = null
    }

    internal suspend fun restoreDraft() {
        val kept = edits.unsent
        if (currentDraft.isEmpty && !kept.isEmpty) {
            edits.unsent = CommentDraft()
            use(kept)
        }
        if (!currentDraft.isEmpty) return
        val saved = session.commentDrafts.read(id) ?: return
        val parent = threads.firstOrNull { it.id == saved.parentId }?.root
        if (currentDraft.isEmpty) {
            use(CommentDraft(saved.text, parent, saved.timestamp.takeIf { parent == null }))
        }
    }

    internal suspend fun keepDraft() {
        restoreDraft()
        try {
            snapshotFlow { currentDraft }
                .drop(1)
                .collectLatest { draft ->
                    delay(DRAFT_PAUSE)
                    session.commentDrafts.write(id, draft)
                }
        } finally {
            withContext(NonCancellable) { session.commentDrafts.write(id, currentDraft) }
        }
    }

    private fun use(saved: CommentDraft) {
        draft = saved.text
        replyingTo = saved.parent
        composerTimestamp = saved.timestamp
        editing = saved.editing
    }

    fun canEdit(comment: CapComment): Boolean =
        commentsEnabled &&
            isMine(comment) &&
            deliveries[comment.id] != Delivery.Sending &&
            (deliveries[comment.id] == null || comment.id in replaced || currentDraft.isEmpty) &&
            detail?.comments.orEmpty().none { it.parentCommentId == comment.id }

    fun startEditing(comment: CapComment) {
        if (!canEdit(comment)) return
        if (deliveries[comment.id] == Delivery.Failed && comment.id !in replaced) {
            removeLocal(comment.id)
            use(comment.asDraft())
            requestComposer()
            return
        }
        requestComposer()
        if (editing == null) setAside = currentDraft
        use(CommentDraft(comment.content, null, comment.timestamp, comment))
    }

    private fun CapComment.asDraft() =
        CommentDraft(
            content,
            threads.firstOrNull { it.id == parentCommentId }?.root,
            timestamp,
        )

    fun cancelEditing() {
        if (editing == null) return
        use(setAside ?: CommentDraft())
        setAside = null
    }

    fun sendComment(): Job? {
        if (detail == null || !commentsEnabled) return null
        val text = draft.trim().clippedToComment()
        if (text.isEmpty()) return null
        editing?.let { original ->
            cancelEditing()
            return if (text == original.content) null else replaceComment(original, text)
        }
        val parent = replyingTo
        val timestamp = if (parent == null) composerTimestamp else null
        use(CommentDraft())
        val placeholder = localComment(CommentKind.TEXT, text, timestamp, parent?.id)
        addLocal(placeholder)
        highlightedCommentId = placeholder.id
        return deliver(placeholder)
    }

    fun retryComment(comment: CapComment): Job? {
        if (deliveries[comment.id] != Delivery.Failed) return null
        val original = replaced[comment.id] ?: return deliver(comment)
        return replaceComment(original, comment.content)
    }

    private fun deliver(comment: CapComment): Job {
        deliveries = deliveries + (comment.id to Delivery.Sending)
        return session.scope.launch {
            try {
                val created =
                    edits.sending.withLock {
                        api.createComment(
                            id,
                            comment.content,
                            comment.timestamp,
                            comment.parentCommentId,
                        )
                    }
                edits.recordCreated(created)
                keepRow(comment.id, created.id)
                if (highlightedCommentId == comment.id) highlightedCommentId = created.id
                edits.pages.toList().forEach { it.replaceLocal(comment.id, created) }
                if (scope.isActive) {
                    offerUndo(created.id)
                }
            } catch (failure: CapApiException) {
                if (scope.isActive) {
                    deliveries = deliveries + (comment.id to Delivery.Failed)
                } else {
                    edits.failed += comment
                }
                reportUnsent(failure.error)
            }
        }
    }

    /** The comment itself says it wasn't sent, so being offline is only announced elsewhere. */
    private fun reportUnsent(error: CapApiError) {
        if (error != CapApiError.Offline || !scope.isActive) session.toasts.show(error)
    }

    private fun keepRow(from: String, to: String) {
        rowKeys[to] = rowKey(from)
    }

    private fun offerUndo(commentId: String) {
        undoableCommentId = commentId
        scope.launch {
            delay(UNDO_WINDOW)
            if (undoableCommentId == commentId) undoableCommentId = null
        }
    }

    fun undoSend(comment: CapComment): Job? {
        if (undoableCommentId != comment.id) return null
        undoableCommentId = null
        if (currentDraft.isEmpty) {
            use(comment.asDraft())
        }
        return remove(comment, after = Duration.ZERO)
    }

    private fun replaceComment(original: CapComment, text: String): Job {
        val edited = original.copy(content = text)
        replaced[original.id] = original
        replaceLocal(original.id, edited)
        deliveries = deliveries + (original.id to Delivery.Sending)
        return session.scope.launch {
            var created: CapComment? = null
            try {
                if (keepsAnswered(original)) return@launch
                created = api.createComment(id, text, original.timestamp, original.parentCommentId)
                api.deleteComment(original.id)
                edits.recordCreated(created)
                edits.recordDeleted(original.id)
                keepRow(original.id, created.id)
                replaced -= original.id
                edits.pages.toList().forEach { it.replaceLocal(original.id, created) }
            } catch (failure: CapApiException) {
                deliveries = deliveries + (original.id to Delivery.Failed)
                reportUnsent(failure.error)
                val copy = created ?: return@launch
                edits.recordDeleted(copy.id)
                try {
                    api.deleteComment(copy.id)
                } catch (_: CapApiException) {
                    edits.recordRestored(copy.id)
                }
            }
        }
    }

    /** Replacing a comment takes its replies with it, and one may have come in since we looked. */
    private suspend fun keepsAnswered(original: CapComment): Boolean {
        val asked = edits.count
        val fresh = api.cap(id)
        if (fresh.comments.none { it.parentCommentId == original.id }) return false
        replaced -= original.id
        edits.pages.toList().forEach { it.replaceLocal(original.id, original) }
        if (scope.isActive) show(fresh, asked)
        session.toasts.show(COMMENT_ANSWERED, CapIcons.Reply)
        return true
    }

    fun react(emoji: String, playbackTime: Double): Job? {
        if (detail == null || !reactionsEnabled) return null
        val placeholder =
            localComment(CommentKind.EMOJI, emoji, feedbackTimestamp(playbackTime), null)
        if (!flights.launch(emoji, placeholder)) burst(emoji)
        addLocal(placeholder)
        deliveries = deliveries + (placeholder.id to Delivery.Sending)
        return session.scope.launch {
            try {
                val created = api.createReaction(id, emoji, placeholder.timestamp)
                edits.recordCreated(created)
                flights.rename(placeholder.id, created.id)
                edits.pages.toList().forEach { it.replaceLocal(placeholder.id, created) }
            } catch (failure: CapApiException) {
                if (scope.isActive) removeLocal(placeholder.id)
                session.toasts.show(failure.error)
            }
        }
    }

    fun removeReaction(reaction: CapComment): Job {
        reactionProblem = null
        return remove(reaction, after = Duration.ZERO)
    }

    fun reactionsOpened() {
        reactionsOpen = true
        reactionProblem = null
    }

    fun reactionsClosed() {
        reactionsOpen = false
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
        val justSent = flights.justSent()
        detail.comments
            .asSequence()
            .filter { comment ->
                val time = comment.timestamp
                comment.type == CommentKind.EMOJI &&
                    comment.id !in justSent &&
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
        if (deliveries[comment.id] == Delivery.Failed && comment.id !in replaced) {
            removeLocal(comment.id)
            return null
        }
        replaced.remove(comment.id)?.let { replaceLocal(comment.id, it) }
        if (editing?.id == comment.id) cancelEditing()
        return remove(comment, after = UNDO_WINDOW)
    }

    private fun remove(comment: CapComment, after: Duration): Job {
        val removed =
            detail?.comments.orEmpty().filter {
                it.id == comment.id || it.parentCommentId == comment.id
            }
        edits.recordDeleted(comment.id)
        edits.pages.toList().forEach { it.removeDeleted(comment.id) }
        fun restore() {
            edits.recordRestored(comment.id)
            edits.pages.toList().forEach { it.putBack(removed) }
        }
        var asked = false
        val deletion =
            session.scope.launch {
                delay(after)
                asked = true
                try {
                    api.deleteComment(comment.id)
                } catch (failure: CapApiException) {
                    restore()
                    if (comment.type == CommentKind.EMOJI && reactionsOpen) {
                        reactionProblem = failure.error
                    } else session.toasts.show(failure.error)
                }
            }
        if (after > Duration.ZERO) {
            session.toasts.show(
                COMMENT_DELETED,
                CapIcons.Delete,
                action =
                    Toast.Action(UNDO) {
                        if (!asked) {
                            deletion.cancel()
                            restore()
                        }
                    },
            )
        }
        return deletion
    }

    private fun putBack(comments: List<CapComment>) {
        val detail = detail ?: return
        val present = detail.comments.mapTo(HashSet()) { it.id }
        val missing = comments.filter { it.id !in present }
        content = Content.Loaded(detail.copy(comments = detail.comments + missing))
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

    private fun addLocal(comment: CapComment) {
        val detail = detail ?: return
        content = Content.Loaded(detail.copy(comments = detail.comments + comment))
    }

    private fun replaceLocal(localId: String, comment: CapComment) {
        if (comment.id in edits.deleted || comment.parentCommentId in edits.deleted) {
            removeLocal(localId)
            return
        }
        deliveries = deliveries - localId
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
        deliveries = deliveries - localId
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

    /**
     * The files leave this phone once the server has them all, so the server has the video then.
     */
    fun reportPlaybackFailure() {
        if (!playsOwnFilm) {
            playbackFailed = true
            return
        }
        ownFilmFailed = true
        mediaUrl = null
        if (detail == null) return
        scope.launch {
            refresh().join()
            playbackFailed = mediaUrl == null && detail?.cap?.isProcessing != true
        }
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
                fetch()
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
                (fresh.transcriptionStatus == TranscriptionStatus.COMPLETE ||
                    !hasPlayback && !fresh.cap.isProcessing)
        ) {
            refetchTranscriptUrl()
        }
        if (transcript is Transcript.Unavailable) transcript = Transcript.Idle
        loadTranscriptIfNeeded()
    }

    private suspend fun refetchTranscriptUrl() {
        try {
            transcriptUrl = api.playback(id).transcriptUrl
            hasPlayback = true
        } catch (_: CapApiException) {}
    }

    companion object {
        val UNDO_WINDOW = ToastCenter.ACTION_DURATION
        private val DRAFT_PAUSE = 400.milliseconds
        private const val ON_THIS_PHONE = "file:"
        private const val DEFAULT_REACTION = "👍"
        private const val UNDO = "Undo"
        private const val COMMENT_DELETED = "Comment deleted"
        private const val COMMENT_ANSWERED = "Someone replied, so your comment stays as it was"
        private const val MIN_FEEDBACK_TIME = 0.5
        private const val MOMENT_SECONDS = 5.0
        private const val MAX_BURSTS = 12
        private const val MAX_BURSTS_PER_STEP = 3
        private const val MAX_BURST_STEP = 1.5
        private const val BURST_LANE_START = 0.15
        private const val BURST_LANE_END = 0.85
        private val BURST_GAP = 80.milliseconds
        private const val POLL_ATTEMPTS = 34
        private val POLL_FIRST = 6.seconds
        private val POLL_MOVING = 3.seconds
        private val POLL_LONGEST = 30.seconds
        private val viewSession: String by lazy {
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

/**
 * The editor's last [picture]. In the new video it is at [after], if that is known, and in the
 * video as it was, which comes back when the edit fails, at [before].
 */
internal class HeldFrame(val picture: ImageBitmap, val after: Double?, val before: Double)
