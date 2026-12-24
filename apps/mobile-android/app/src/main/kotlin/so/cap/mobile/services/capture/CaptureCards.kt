package so.cap.mobile.services.capture

import android.animation.ValueAnimator
import android.app.ActivityOptions
import android.content.ComponentCallbacks
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Rect
import android.media.MediaMetadataRetriever
import android.os.Build
import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.tween
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect as ComposeRect
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.toComposeRect
import androidx.compose.ui.platform.AndroidUiDispatcher
import androidx.core.graphics.scale
import androidx.core.net.toUri
import java.io.File
import java.io.IOException
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.kit.CapFormat
import so.cap.kit.CapId
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.app.Appearance
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.capLink
import so.cap.mobile.app.capOnScreen
import so.cap.mobile.app.decodedFrame
import so.cap.mobile.app.online
import so.cap.mobile.app.studioIntent
import so.cap.mobile.designsystem.CapHaptics
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.screenshot.ScreenshotDoorActivity
import so.cap.mobile.features.screenshot.copyImage
import so.cap.mobile.features.screenshot.saveImage
import so.cap.mobile.features.screenshot.shareSheet
import so.cap.mobile.services.ScreenshotService

/**
 * The card a capture leaves in the corner, over whatever app is open. Each function returns whether
 * a card was shown: it isn't when Cap may not draw over other apps or is already on screen.
 */
class CaptureCards(
    private val context: Context,
    private val screenshots: ScreenshotProjects,
    private val notices: CaptureNotices,
    private val appearance: Flow<Appearance>,
) {
    private val scope = CoroutineScope(SupervisorJob() + AndroidUiDispatcher.Main)
    private var current: Shown? = null
    private val app
        get() = context.applicationContext as CapApplication

    private val services
        get() = app.services

    /**
     * [place] is where on the screen the picture was taken, under a [statusBar] that tall. [saved]
     * is the project it ends up in, or null if it couldn't be kept.
     */
    fun screenshot(
        picture: Bitmap,
        place: Rect,
        statusBar: Int,
        saved: Deferred<String?>,
    ): Boolean {
        picture.setHasMipMap(true)
        val state = CardState(picture.asImageBitmap())
        return show(state, place.toComposeRect()) { card ->
            val exported = { act: suspend (File) -> Unit ->
                scope.launch {
                    val id = saved.await() ?: return@launch card.close()
                    ScreenshotService.opened(id)
                    val file =
                        withContext(Dispatchers.IO) {
                            try {
                                screenshots.source(id).copyTo(screenshots.export(id))
                            } catch (_: IOException) {
                                null
                            }
                        } ?: return@launch card.close()
                    act(file)
                }
            }
            scope.launch {
                val id = saved.await() ?: return@launch card.close()
                if (card.hidden()) {
                    withContext(Dispatchers.IO) { notices.screenshot(id, picture) }
                }
            }
            CardText(
                title = context.getString(R.string.capture_card_screenshot),
                openLabel = context.getString(R.string.capture_card_edit),
                actions =
                    listOf(
                        CardAction(
                            CapIcons.Share,
                            context.getString(R.string.capture_card_share),
                        ) {
                            exported { file ->
                                card.leaveFor(shareSheet(context, file))
                            }
                        },
                        CardAction(
                            CapIcons.Copy,
                            context.getString(R.string.capture_card_copy),
                            context.getString(R.string.capture_card_copied),
                        ) {
                            exported { file ->
                                copyImage(context, file)
                                card.finish(1)
                            }
                        },
                        CardAction(
                            CapIcons.Download,
                            context.getString(R.string.capture_card_save),
                            context.getString(R.string.capture_card_saved),
                            context.getString(R.string.capture_card_not_saved),
                        ) {
                            exported { file ->
                                val kept =
                                    withContext(Dispatchers.IO) {
                                        saveImage(context, file)
                                    }
                                card.finish(2, kept)
                            }
                        },
                    ),
                onOpen = {
                    scope.launch {
                        val id = saved.await() ?: return@launch card.close()
                        card.edit(id, statusBar)
                    }
                },
                onDismissed = {
                    scope.launch { saved.await()?.let(ScreenshotService::opened) }
                },
            )
        }
    }

    /**
     * An Instant recording, which goes on uploading: [recent] is how far it is. Its link can be on
     * the clipboard a while after it ends, and never is when the phone is offline. If it was
     * [cutShort], the notice that says why is the only one.
     */
    suspend fun recording(
        jobId: String,
        seconds: Double,
        cutShort: Boolean,
        recent: () -> RecentRecording?,
    ): Boolean {
        val picture = notices.picture(jobId)
        val length = CapFormat.timestamp(seconds)
        val copied = { recent()?.takeIf { it.linkCopied } }
        val post = { cap: RecentRecording?, online: Boolean ->
            val share = cap?.shareUrl?.let(::shareLink)
            val status = context.getString(status(recent(), online))
            notices.recording(picture, length, status, open(cap, home()), share)
        }
        val notice: suspend () -> Unit = {
            val now = copied()
            post(now, context.online().first())
            if (now == null) {
                withTimeoutOrNull(CaptureNotices.RECORDING_MILLIS) {
                        snapshotFlow(copied).filterNotNull().first()
                    }
                    ?.takeIf { notices.showsRecording() }
                    ?.let { post(it, true) }
            }
        }
        val shown = recording(picture, length, home(), recent) { if (!cutShort) notice() }
        if (!shown && !cutShort && !context.capOnScreen()) scope.launch { notice() }
        return shown
    }

    /**
     * A recording that stays on the phone and opens in Studio. Its own notice says the rest, and is
     * told when the card was [hidden] after all.
     */
    fun recording(
        projectId: String,
        picture: Bitmap?,
        seconds: Double,
        hidden: () -> Unit,
    ): Boolean =
        recording(
            picture,
            CapFormat.timestamp(seconds),
            studioIntent(context, projectId),
            recent = null,
            hidden,
        )

    /** The recording in [video] as it is [at] so many seconds. */
    suspend fun picture(video: File, at: Double): Bitmap? =
        withContext(Dispatchers.IO) { frame(video, at) }

    private fun frame(video: File, at: Double): Bitmap? {
        val retriever = MediaMetadataRetriever()
        return try {
            retriever.setDataSource(video.path)
            decodedFrame {
                retriever.getFrameAtTime(
                    (at * 1_000_000).toLong(),
                    MediaMetadataRetriever.OPTION_CLOSEST,
                )
            }
                ?.let {
                    val scale = FRAME_PIXELS.toFloat() / minOf(it.width, it.height)
                    it.scale((it.width * scale).roundToInt(), (it.height * scale).roundToInt())
                }
        } catch (_: RuntimeException) {
            null
        } finally {
            retriever.release()
        }
    }

    private fun recording(
        picture: Bitmap?,
        length: String,
        unlinked: Intent,
        recent: (() -> RecentRecording?)?,
        hidden: suspend () -> Unit,
    ): Boolean {
        val copied = { recent?.invoke()?.takeIf { it.linkCopied } }
        return show(CardState(picture?.asImageBitmap(), length)) { card ->
            val online = mutableStateOf(true)
            val text = { cap: RecentRecording? ->
                recordingText(card, cap, unlinked, sends = recent != null) {
                    status(recent?.invoke(), online.value)
                }
            }
            card.scope.launch { context.online().collect { online.value = it } }
            card.scope.launch { card.linked(text(snapshotFlow(copied).filterNotNull().first())) }
            scope.launch { if (card.hidden()) hidden() }
            text(copied())
        }
    }

    /** A recording that [sends] itself has a link to share in a while, so there is room for it. */
    private fun recordingText(
        card: Shown,
        cap: RecentRecording?,
        unlinked: Intent,
        sends: Boolean,
        status: () -> Int,
    ): CardText {
        val openIt = { card.leaveFor(open(cap, unlinked).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
        return CardText(
            title = context.getString(R.string.capture_card_recording),
            openLabel = context.getString(R.string.capture_card_open_recording),
            status = { CardStatus(status(), STATUSES) },
            actions =
                listOfNotNull(
                    CardAction(
                        CapIcons.External,
                        context.getString(R.string.capture_card_open),
                        run = openIt,
                    ),
                    CardAction(
                            CapIcons.Share,
                            context.getString(R.string.capture_card_share),
                            ready = cap?.shareUrl != null,
                        ) {
                            cap?.shareUrl?.let { card.leaveFor(shareLink(it)) }
                        }
                        .takeIf { sends },
                ),
            reached = 1,
            onOpen = openIt,
        )
    }

    private fun status(recent: RecentRecording?, online: Boolean): Int =
        when {
            recent?.linkCopied == true -> R.string.capture_card_link_copied
            recent?.status !is RecentStatus.Uploading -> R.string.capture_card_on_phone
            online -> R.string.capture_card_uploading
            else -> R.string.capture_card_waiting
        }

    private fun open(cap: RecentRecording?, unlinked: Intent): Intent =
        cap?.capId?.let(CapId::parse)?.let {
            Intent(Intent.ACTION_VIEW, capLink(it).toUri(), context, MainActivity::class.java)
        } ?: unlinked

    private fun home(): Intent =
        checkNotNull(context.packageManager.getLaunchIntentForPackage(context.packageName))

    private fun shareLink(link: String): Intent =
        Intent.createChooser(
                Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, link),
                null,
            )
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    suspend fun dismiss() = withContext(Dispatchers.Main.immediate) { current?.close() ?: Unit }

    private fun show(
        state: CardState,
        place: ComposeRect? = null,
        text: (Shown) -> CardText,
    ): Boolean {
        val overlay = if (context.capOnScreen()) null else overlayContext(context)
        if (overlay == null) return false
        current?.close()
        val card = Shown(overlay, state, place, text)
        current = card
        return card.open().also { if (!it) card.close() }
    }

    private class CardText(
        val title: String,
        val openLabel: String,
        val actions: List<CardAction>,
        val status: @Composable () -> CardStatus? = { null },
        /** The action that swiping up takes. */
        val reached: Int = 0,
        val onOpen: () -> Unit,
        val onDismissed: () -> Unit = {},
    ) {
        val reachedAction = actions.getOrNull(reached)?.takeIf { it.ready }
    }

    private inner class Shown(
        private val overlay: Context,
        private val state: CardState,
        taken: ComposeRect?,
        text: (Shown) -> CardText,
    ) : CardHand, ComponentCallbacks {
        val scope = CoroutineScope(SupervisorJob() + AndroidUiDispatcher.Main)
        private val density = overlay.resources.displayMetrics.density
        private val moves = ValueAnimator.areAnimatorsEnabled()
        private var text by mutableStateOf(text(this))
        private val lift = Animatable(0f)
        private val place = Animatable(Offset.Zero, Offset.VectorConverter)
        private var timer: Job? = null
        private var dragged = Offset.Zero
        private var closed = false
        private var left = false
        private lateinit var haptics: CapHaptics

        private val card =
            ComposeOverlay(overlay, TITLE, frame = { CardFrame(it, this) }) {
                Themed {
                    CaptureCard(
                        state,
                        this.text.title,
                        this.text.openLabel,
                        this.text.status(),
                        this.text.actions,
                        this.text.reachedAction,
                        this.text.onOpen,
                        ::keep,
                        ::dismiss,
                    )
                }
            }

        private val stage =
            state.picture
                ?.takeIf { moves && taken != null }
                ?.let { picture ->
                    ComposeOverlay(overlay, STAGE_TITLE) {
                            CaptureStage(
                                picture,
                                checkNotNull(taken),
                                { state.spot },
                                ::openUp,
                                ::landed,
                            )
                        }
                        .apply { cover(overlay) }
                }

        fun open(): Boolean {
            settle()
            if (!card.open()) return false
            context.registerComponentCallbacks(this)
            haptics = CapHaptics(card.root)
            haptics.confirm()
            if (stage?.open() != true) {
                openUp()
                landed()
            }
            scope.launch { goWhenCapOpens() }
            return true
        }

        /** Cap says the same as the card, which would only cover it. */
        private suspend fun goWhenCapOpens() {
            app.window.inFront.first { it }
            if (!left) leave()
        }

        /** The link was copied, and [now] is what there is to say about it. */
        suspend fun linked(now: CardText) {
            if (state.done != null) return
            text = now
            if (state.landed) run()
            // From Android 13 the system shows what was copied, in the other corner but as wide.
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
            if (moves) lift.animateTo(CLIPBOARD, CapMotion.smooth()) { settle() }
            else lift.snapTo(CLIPBOARD)
            settle()
        }

        private fun landed() {
            state.landed = true
            card.root.afterDrawn { stage?.close() }
            run()
        }

        private fun openUp() {
            scope.launch {
                if (moves) state.opened.animateTo(1f, CapMotion.snappy())
                else state.opened.snapTo(1f)
            }
        }

        private fun run() {
            timer?.cancel()
            if (state.kept || closed || left) return
            val manager = context.getSystemService(AccessibilityManager::class.java)
            // Someone exploring by touch needs time to find it, so it waits for them.
            if (manager.isTouchExplorationEnabled) return
            val millis =
                manager.getRecommendedTimeoutMillis(
                    TIME_MILLIS,
                    AccessibilityManager.FLAG_CONTENT_CONTROLS or
                        AccessibilityManager.FLAG_CONTENT_TEXT,
                )
            timer = scope.launch {
                state.time.snapTo(1f)
                if (moves) launch { state.time.animateTo(0f, tween(millis, easing = LinearEasing)) }
                delay(millis.toLong())
                leave()
            }
        }

        private fun keep() {
            state.kept = true
            timer?.cancel()
        }

        private fun dismiss() {
            text.onDismissed()
            leave()
        }

        /** Says how the action at [index] went, then goes. */
        fun finish(index: Int, worked: Boolean = true) {
            timer?.cancel()
            state.failed = !worked
            state.done = text.actions[index]
            if (worked) haptics.confirm() else haptics.reject()
            scope.launch {
                delay(if (worked) DONE_MILLIS else FAILED_MILLIS)
                leave()
            }
        }

        /** Starts [intent] while the card is still there, which is what lets Android allow it. */
        fun leaveFor(intent: Intent) {
            if (left) return
            left = true
            timer?.cancel()
            val cap = intent.component?.packageName == context.packageName
            scope.launch {
                if (cap) {
                    // What is beside the picture has no part in what comes next.
                    scope.launch { state.rest.animateTo(0f, CapMotion.fade()) }
                    withTimeoutOrNull(COVERED_MILLIS) {
                        context.nextDrawn {
                            context.startActivity(intent, growing().toBundle())
                        }
                    }
                } else {
                    context.startActivity(intent)
                }
                leave()
            }
        }

        /**
         * The picture goes to its place in the editor by itself and Cap starts under it. Where that
         * place can't be known before the editor is laid out, the editor grows from it.
         */
        fun edit(id: String, statusBar: Int) {
            if (left) return
            val door =
                ScreenshotDoorActivity.intent(context, id).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            val flight = flight(statusBar) ?: return leaveFor(door)
            left = true
            timer?.cancel()
            services.screenshotAhead.start(id)
            scope.launch {
                try {
                    if (!flight.open()) {
                        left = false
                        return@launch leaveFor(door)
                    }
                    state.landed = false
                    scope.launch { state.rest.animateTo(0f, CapMotion.fade()) }
                    val near = CompletableDeferred<Unit>()
                    val editor = scope.launch {
                        near.await()
                        withTimeoutOrNull(COVERED_MILLIS) {
                            context.nextDrawn {
                                context.startActivity(
                                    door
                                        .setClass(context, MainActivity::class.java)
                                        .addFlags(Intent.FLAG_ACTIVITY_NO_ANIMATION)
                                )
                            }
                        }
                    }
                    flight.fly { near.complete(Unit) }
                    editor.join()
                    flight.land()
                } finally {
                    flight.close()
                    close()
                }
            }
        }

        private fun flight(statusBar: Int): PictureFlight? {
            val picture = state.picture
            val spot = state.spot
            val now = overlay.resources.configuration
            val upright = now.orientation == Configuration.ORIENTATION_PORTRAIT
            val told = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R || statusBar > 0
            return if (
                picture == null ||
                    spot == null ||
                    !moves ||
                    !upright ||
                    !told ||
                    now.fontScale > 1f ||
                    services.vault.credentials == null
            )
                null
            else PictureFlight(overlay, picture, spot, statusBar)
        }

        private fun growing(): ActivityOptions {
            val root = card.root
            val at = IntArray(2).also(root::getLocationOnScreen)
            val picture = state.spot ?: ComposeRect(0f, 0f, 1f, 1f)
            return ActivityOptions.makeScaleUpAnimation(
                root,
                picture.left.roundToInt() - at[0],
                picture.top.roundToInt() - at[1],
                picture.width.roundToInt(),
                picture.height.roundToInt(),
            )
        }

        private fun leave() {
            timer?.cancel()
            scope.launch {
                if (moves) state.leaving.animateTo(1f, CapMotion.fade())
                close()
            }
        }

        /** Whether the app in front has hidden the card, in which case the card is closed. */
        suspend fun hidden(): Boolean {
            // A busy phone can take seconds to show it, and until then it looks hidden too.
            withTimeoutOrNull(LANDED_MILLIS) { snapshotFlow { state.landed }.first { it } }
            delay(HIDDEN_AFTER_MILLIS)
            if (closed || !overlaysHidden()) return false
            close()
            return true
        }

        fun close() {
            if (closed) return
            closed = true
            context.unregisterComponentCallbacks(this)
            stage?.close()
            card.close()
            if (current === this) current = null
            scope.cancel()
        }

        private fun settle() {
            val edges = systemEdges(overlay)
            val gap = ((EDGE - CARD_MARGIN.value) * density).roundToInt()
            card.params.x = edges.right + gap - place.value.x.roundToInt()
            card.params.y =
                edges.bottom + gap + (lift.value * density).roundToInt() -
                    place.value.y.roundToInt()
            card.update()
        }

        override fun touched() {
            timer?.cancel()
            scope.launch { state.time.snapTo(1f) }
        }

        override fun held() {
            if (state.done != null) return
            haptics.detent()
            keep()
        }

        override fun dragged(byX: Float, byY: Float) {
            if (state.done != null) return
            dragged = Offset(byX, byY)
            val reaching = text.reachedAction != null && byY < -REACH * density && -byY > byX
            if (reaching != state.reaching) {
                state.reaching = reaching
                if (reaching) haptics.detent()
            }
            // Up is an action rather than a way out, so the card resists it.
            val room = ROOM * density
            val y = if (byY < 0) -room * (1 - exp(byY / room)) else byY
            scope.launch {
                place.snapTo(Offset(byX, y))
                settle()
            }
        }

        override fun released(velocityX: Float, velocityY: Float) {
            if (closed || state.done != null) return
            val action = text.reachedAction
            if (state.reaching && action != null) {
                state.reaching = false
                dragged = Offset.Zero
                return action.run()
            }
            state.reaching = false
            val fast = maxOf(velocityX, velocityY) > THROW * density
            val far = maxOf(dragged.x, dragged.y) > AWAY * density
            val thrown = dragged != Offset.Zero && (fast || far)
            dragged = Offset.Zero
            if (!thrown) {
                back()
                return run()
            }
            text.onDismissed()
            scope.launch {
                val speed = maxOf(hypot(velocityX, velocityY), 900 * density)
                val direction = if (fast) Offset(velocityX, velocityY) else place.value
                val length = maxOf(direction.getDistance(), 1f)
                val end = place.value + direction / length * (FLY * density)
                if (moves) {
                    place.animateTo(
                        end,
                        tween((FLY * density / speed * 1000).roundToInt().coerceIn(80, 260)),
                    ) {
                        settle()
                    }
                }
                close()
            }
        }

        private fun back() {
            dragged = Offset.Zero
            scope.launch {
                if (moves)
                    place.animateTo(Offset.Zero, CapMotion.snappy(Offset(0.5f, 0.5f))) { settle() }
                else place.snapTo(Offset.Zero)
                settle()
            }
        }

        override fun onConfigurationChanged(newConfig: Configuration) = settle()

        @Deprecated("Deprecated in Java") override fun onLowMemory() = Unit

        @Composable
        private fun Themed(content: @Composable () -> Unit) {
            val chosen by appearance.collectAsState(Appearance.System)
            val dark =
                when (chosen) {
                    Appearance.System -> isSystemInDarkTheme()
                    Appearance.Light -> false
                    Appearance.Dark -> true
                }
            CapTheme(dark, content)
        }
    }

    private companion object {
        const val TITLE = "Cap capture"
        const val STAGE_TITLE = "Cap capture picture"
        val STATUSES =
            listOf(
                R.string.capture_card_link_copied,
                R.string.capture_card_uploading,
                R.string.capture_card_waiting,
                R.string.capture_card_on_phone,
            )
        const val FRAME_PIXELS = 720
        const val TIME_MILLIS = 6_000
        const val DONE_MILLIS = 700L
        const val FAILED_MILLIS = 2_500L
        const val LANDED_MILLIS = 3_000L
        const val HIDDEN_AFTER_MILLIS = 700L
        const val COVERED_MILLIS = 1_500L
        const val EDGE = 12f
        const val CLIPBOARD = 100f
        const val REACH = 72f
        const val ROOM = 120f

        /** Less than there is between the far end of the card and the edge of the screen. */
        const val AWAY = 48f
        const val THROW = 700f
        const val FLY = 360f
    }
}
