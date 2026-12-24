package so.cap.mobile

import android.app.Activity
import android.app.UiModeManager
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.browser.auth.AuthTabIntent
import androidx.browser.customtabs.CustomTabsClient
import androidx.browser.customtabs.CustomTabsService
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.core.graphics.drawable.toDrawable
import androidx.core.net.toUri
import androidx.core.view.WindowCompat
import androidx.lifecycle.DEFAULT_ARGS_KEY
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.createSavedStateHandle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.viewmodel.MutableCreationExtras
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import androidx.window.core.layout.WindowSizeClass
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.AuthCallback
import so.cap.kit.DeepLink
import so.cap.mobile.app.AppModel
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.Appearance
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.Phase
import so.cap.mobile.app.PhoneStorage
import so.cap.mobile.app.RecorderSurfaceCenter
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.app.ScreenshotProjects
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.designsystem.LocalStatusBarGround
import so.cap.mobile.designsystem.LocalToastFloor
import so.cap.mobile.designsystem.StatusBarGround
import so.cap.mobile.designsystem.ToastFloor
import so.cap.mobile.features.auth.SignInScreen
import so.cap.mobile.features.auth.authTabBrowser
import so.cap.mobile.features.auth.underLeavingKeyboard
import so.cap.mobile.features.cap.CapDetailModels
import so.cap.mobile.features.cap.LocalCapPreload
import so.cap.mobile.features.cap.LocalPictureInPicture
import so.cap.mobile.features.cap.PictureInPicture
import so.cap.mobile.features.cap.PictureInPictureParamsEffect
import so.cap.mobile.features.launch.LaunchMark
import so.cap.mobile.features.launch.LocalLaunchMark
import so.cap.mobile.features.screenshot.ScreenshotAhead
import so.cap.mobile.services.CapDeletionWork
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState
import so.cap.mobile.services.StudioRecordingService
import so.cap.mobile.services.StudioRecordingState

class MainActivity : ComponentActivity() {
    private val services
        get() = (application as CapApplication).services

    private val model: AppModel by viewModels {
        viewModelFactory {
            initializer {
                val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
                AppModel(
                    services.vault,
                    services.api,
                    scope,
                    services.unauthorized,
                    services::removeLocalData,
                    MutableCreationExtras(this)
                        .apply { set(DEFAULT_ARGS_KEY, Bundle.EMPTY) }
                        .createSavedStateHandle(),
                    services.signInMemory,
                    discardUnfinishedRecordings = services::discardUnfinishedRecordings,
                    resumeUploads = services::resumeUploads,
                )
            }
        }
    }

    private val sessions: SessionHolder by viewModels {
        viewModelFactory {
            initializer {
                val services = services
                val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
                SessionHolder(model.phase, scope) { credentials, sessionScope ->
                    SessionModel(
                        services.api,
                        services.cache,
                        credentials,
                        sessionScope,
                        deletionWork = CapDeletionWork(services::workManager, credentials.userId),
                        onDeleted = { id ->
                            sessionScope.launch(Dispatchers.IO) { services.editFiles.forget(id) }
                        },
                    )
                }
            }
        }
    }

    private val capModels: CapDetailModels by viewModels {
        viewModelFactory {
            initializer {
                CapDetailModels(
                    application,
                    services.api,
                    services.media,
                    services.playback,
                    (application as CapApplication).nowPlaying,
                    services.outgoing,
                )
            }
        }
    }

    private lateinit var pictureInPicture: PictureInPicture

    internal val launchMark = LaunchMark()
    private val statusBarGround = StatusBarGround()
    private val toastFloor = ToastFloor()

    internal val firstFrame = FirstFrame()

    private var onScreen = false

    private var browserClosed = false

    private val authTab =
        AuthTabIntent.registerActivityResultLauncher(this) { result ->
            val callback = result.resultUri?.takeIf { result.resultCode == AuthTabIntent.RESULT_OK }
            when {
                callback != null -> model.finishAuthTab(callback.toString())
                result.resultCode == AuthTabIntent.RESULT_CANCELED -> browserClosed = true
                else -> signIn?.failProvider()
            }
        }

    private val signIn
        get() = (model.phase.value as? Phase.SignedOut)?.signIn

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) {
            intent?.let(::handle)
            if (!firstFrame.held) launchMark.attach(this)
        }
        followAppearance()
        val pictureInPicture = PictureInPicture(this)
        this.pictureInPicture = pictureInPicture
        addOnPictureInPictureModeChangedListener { mode ->
            pictureInPicture.modeChanged(
                active = mode.isInPictureInPictureMode,
                closed = lifecycle.currentState == Lifecycle.State.CREATED,
            )
        }
        lifecycleScope.launch { services.resumeUploads() }
        services.recordingCoordinator.start()
        setContent {
            CompositionLocalProvider(
                LocalImageLoader provides services.images,
                LocalCapEnvironment provides services.environment,
                LocalPictureInPicture provides pictureInPicture,
                LocalCapPreload provides
                    { id ->
                        sessions.session?.let { capModels.prepare(Route.Cap(id), it) }
                    },
                LocalLaunchMark provides launchMark,
                LocalFirstFrame provides firstFrame,
                LocalStatusBarGround provides statusBarGround,
                LocalToastFloor provides toastFloor,
            ) {
                val appearance by
                    services.settings.appearance.collectAsState(
                        initial = services.settings.loadedAppearance ?: Appearance.System
                    )
                val systemDark = isSystemInDarkTheme()
                CapTheme(
                    darkTheme =
                        when (appearance) {
                            Appearance.System -> systemDark
                            Appearance.Light -> false
                            Appearance.Dark -> true
                        }
                ) {
                    PictureInPictureParamsEffect(pictureInPicture)
                    OrientationPolicy(this)
                    Box(Modifier.fillMaxSize().semantics { testTagsAsResourceId = true }) {
                        Root(
                            model,
                            sessions,
                            capModels,
                            services.uploadCenter,
                            services.recordingCoordinator,
                            services.capture,
                            services.recorderSurfaces,
                            services.version,
                            services.studioProjects,
                            services.screenshotProjects,
                            services.screenshotAhead,
                            services.media,
                            services.speechModels,
                            services.storage,
                            services.settings,
                            services.firstRun,
                            ::signInWith,
                        )
                    }
                }
            }
        }
    }

    // Android remembers this for the splash, which is drawn before any of Cap's code runs.
    private fun followAppearance() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        lifecycleScope.launch(Dispatchers.Default) {
            val modes = getSystemService(UiModeManager::class.java)
            services.settings.appearance.collect {
                modes.setApplicationNightMode(
                    when (it) {
                        Appearance.System -> UiModeManager.MODE_NIGHT_AUTO
                        Appearance.Light -> UiModeManager.MODE_NIGHT_NO
                        Appearance.Dark -> UiModeManager.MODE_NIGHT_YES
                    }
                )
            }
        }
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) pictureInPicture.enterIfPlaying()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    private fun handle(intent: Intent) {
        intent.getStringExtra(OPEN_SCREENSHOT)?.let {
            services.putAwayFinished()
            ScreenshotService.reopen(it)
            when {
                firstFrame.shows(it) -> services.screenshotAhead.forget()
                opensScreenshot(it) -> {
                    services.screenshotAhead.start(it)
                    if (!onScreen) firstFrame.hold(this)
                }
            }
        }
        intent.getStringExtra(OPEN_STUDIO)?.let {
            services.putAwayFinished()
            StudioRecordingService.reopen(it)
            if (!onScreen) holdForStudio()
        }
        intent.getStringExtra(OPEN_RECORDING)?.let {
            services.putAwayFinished()
            services.recordingCoordinator.openAfter(it)
        }
        intent.dataString?.let { url ->
            val link = DeepLink.parse(url)
            if (link is DeepLink.Share || link is DeepLink.OpenRecorder) services.putAwayFinished()
            // Any app can fire this public link, so it never stops a recording.
            if (link is DeepLink.OpenRecorder) {
                val token = intent.getStringExtra(RecorderSurfaceCenter.EXTRA_START_TOKEN)
                val trusted = services.recorderSurfaces.claimStart(token, link.mode)
                model.openRecorder(link.copy(start = trusted))
            } else {
                model.open(url)
            }
        }
    }

    /** A recording that ended while Cap was away opens as its editor, not as Home first. */
    private fun holdForStudio() {
        val saved = StudioRecordingService.current.value as? StudioRecordingState.Saved ?: return
        if (model.phase.value is Phase.SignedIn && !firstFrame.shows(saved.projectId)) {
            firstFrame.hold(this)
        }
    }

    private fun opensScreenshot(id: String) =
        ScreenshotService.current.value == ScreenshotState.Captured(id) &&
            model.phase.value is Phase.SignedIn &&
            services.screenshotProjects.source(id).isFile

    // A browser without Auth Tab returns through the cap://auth intent filter, and the platform
    // delivers the closed tab's cancelled result before that intent. Waiting for onResume, which
    // always follows onNewIntent, lets the callback be read while the sign-in is still pending.
    override fun onResume() {
        super.onResume()
        if (!onScreen) holdForStudio()
        onScreen = true
        if (browserClosed) {
            browserClosed = false
            signIn?.cancelProvider()
        }
    }

    override fun onStop() {
        super.onStop()
        onScreen = false
        services.leftCap()
    }

    private fun signInWith(provider: String) {
        val signIn = signIn ?: return
        val url = signIn.startProvider(provider)?.toUri() ?: return
        val customTabs = Intent(CustomTabsService.ACTION_CUSTOM_TABS_CONNECTION)
        val customTabsBrowsers =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                packageManager.queryIntentServices(
                    customTabs,
                    PackageManager.ResolveInfoFlags.of(0),
                )
            } else {
                packageManager.queryIntentServices(customTabs, 0)
            }
        val browser =
            authTabBrowser(
                Intent(Intent.ACTION_VIEW, url).resolveActivity(packageManager)?.packageName,
                customTabsBrowsers.map { it.serviceInfo.packageName },
            ) {
                CustomTabsClient.isAuthTabSupported(this, it)
            }
        val tab = AuthTabIntent.Builder().setEphemeralBrowsingEnabled(true).build()
        tab.intent.setPackage(browser)
        try {
            tab.launch(authTab, url, AuthCallback.SCHEME)
        } catch (_: ActivityNotFoundException) {
            signIn.failProvider()
        }
    }

    companion object {
        const val OPEN_SCREENSHOT = "so.cap.mobile.OpenScreenshot"
        const val OPEN_RECORDING = "so.cap.mobile.OpenRecording"
        const val OPEN_STUDIO = "so.cap.mobile.OpenStudio"
    }
}

@Composable
internal fun SystemBarIcons(
    darkStatusBar: Boolean = CapTheme.isDark,
    darkNavigationBar: Boolean = CapTheme.isDark,
) {
    val ground = LocalStatusBarGround.current
    SideEffect { ground?.pageIsLight = !darkStatusBar }
    val window = LocalActivity.current?.window ?: return
    val canvas = CapTheme.colors.canvas.toArgb()
    val configuration = LocalConfiguration.current
    LaunchedEffect(window, configuration, darkStatusBar, darkNavigationBar) {
        val insets = WindowCompat.getInsetsController(window, window.decorView)
        insets.isAppearanceLightStatusBars = !darkStatusBar
        insets.isAppearanceLightNavigationBars = !darkNavigationBar
    }
    LaunchedEffect(window, canvas) {
        window.setBackgroundDrawable(canvas.toDrawable())
        window.isNavigationBarContrastEnforced = false
    }
}

@Composable
private fun OrientationPolicy(activity: Activity) {
    val size = LocalWindowInfo.current.containerSize
    val density = LocalDensity.current.density
    val rotates = allowsRotation(size.width / density, size.height / density)
    LaunchedEffect(activity, rotates) {
        activity.requestedOrientation =
            if (rotates) {
                ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            } else {
                ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            }
    }
}

internal fun allowsRotation(widthDp: Float, heightDp: Float): Boolean =
    maxOf(widthDp, heightDp) >= WindowSizeClass.WIDTH_DP_MEDIUM_LOWER_BOUND &&
        minOf(widthDp, heightDp) >= WindowSizeClass.HEIGHT_DP_MEDIUM_LOWER_BOUND

private const val PHASE_FADE_MILLIS = 300

@Composable
private fun Root(
    model: AppModel,
    sessions: SessionHolder,
    capModels: CapDetailModels,
    uploads: UploadCenter,
    recordings: RecordingCoordinator,
    capture: CapturePreferences,
    surfaces: RecorderSurfaceCenter,
    version: AppVersion,
    studioProjects: StudioProjects,
    screenshotProjects: ScreenshotProjects,
    screenshotAhead: ScreenshotAhead,
    mediaClient: OkHttpClient,
    speechModels: SpeechModels,
    storage: PhoneStorage,
    settings: so.cap.mobile.app.SettingsPreferences,
    firstRun: so.cap.mobile.app.FirstRunPreferences,
    onProvider: (String) -> Unit,
) {
    val phase by model.phase.collectAsState()
    AnimatedContent(
        targetState = phase,
        transitionSpec = {
            fadeIn(tween(PHASE_FADE_MILLIS, PHASE_FADE_MILLIS / 2, EaseInOut)) togetherWith
                fadeOut(tween(PHASE_FADE_MILLIS / 2, easing = EaseInOut))
        },
        contentKey = { (it as? Phase.SignedIn)?.credentials?.apiKey },
    ) { current ->
        when (current) {
            is Phase.SignedOut -> {
                SystemBarIcons()
                SignInScreen(current.signIn, current.notice, onProvider)
            }
            is Phase.SignedIn -> {
                sessions.session
                    ?.takeIf { it.credentials == current.credentials }
                    ?.let { session ->
                        Box(Modifier.fillMaxSize().underLeavingKeyboard()) {
                            MainShell(
                                session = session,
                                capModels = capModels,
                                uploads = uploads,
                                recordings = recordings,
                                shareLink = model.pendingShareLink,
                                onShareLinkOpened = { model.pendingShareLink = null },
                                recorderLaunch = model.pendingRecorderLaunch,
                                onRecorderLaunchOpened = { model.pendingRecorderLaunch = null },
                                capture = capture,
                                surfaces = surfaces,
                                version = version,
                                settings = settings,
                                firstRun = firstRun,
                                signingOut = model.isSigningOut,
                                onSignOut = { model.signOut() },
                                studioProjects = studioProjects,
                                screenshotProjects = screenshotProjects,
                                screenshotAhead = screenshotAhead,
                                mediaClient = mediaClient,
                                speechModels = speechModels,
                                storage = storage,
                            )
                        }
                    }
            }
        }
    }
}
