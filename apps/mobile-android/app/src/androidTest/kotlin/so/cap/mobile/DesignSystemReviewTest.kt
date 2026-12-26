package so.cap.mobile

import android.view.View
import android.view.Window
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapConfirm
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapScopeSegmentedControl
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSlider
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.LocalStatusBarGround
import so.cap.mobile.designsystem.LocalToastFloor
import so.cap.mobile.designsystem.StatusBarGround
import so.cap.mobile.designsystem.ToastFloor
import so.cap.mobile.designsystem.ToastHost
import so.cap.mobile.designsystem.toastsStandHere

class DesignSystemReviewTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createAndroidComposeRule<DesignSystemTestActivity>()

    @Test
    fun selectableControlsExposeTheirSelectedState() {
        compose.setContent {
            CapTheme {
                Column {
                    CapScopeSegmentedControl(
                        options = listOf("Yours", "Team", "Shared"),
                        selectedIndex = 1,
                        onSelected = {},
                    )
                    CapColorSwatch("Blue", selected = true, onClick = {})
                }
            }
        }

        compose.onNode(hasText("Team") and isSelected()).assertIsSelected()
        compose
            .onNode(
                hasText("Team") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)
            )
            .assertExists()
        compose
            .onNode(
                hasText("Yours") and
                    SemanticsMatcher.expectValue(SemanticsProperties.Selected, false)
            )
            .assertExists()
        compose.onNode(hasContentDescription("Blue") and isSelected()).assertIsSelected()
    }

    @Test
    fun verticalSwipeOverASliderScrollsItsParentWithoutChangingTheValue() {
        val sliderValue = mutableFloatStateOf(6f)
        lateinit var scrollState: androidx.compose.foundation.ScrollState
        compose.setContent {
            scrollState = rememberScrollState()
            CapTheme {
                Column(Modifier.fillMaxSize().verticalScroll(scrollState)) {
                    Spacer(Modifier.height(320.dp))
                    CapSlider(
                        label = "Width",
                        value = sliderValue.floatValue,
                        range = 0f..20f,
                        step = 1f,
                        onValueChange = { sliderValue.floatValue = it },
                    )
                    Spacer(Modifier.height(1000.dp))
                }
            }
        }

        val slider =
            compose.onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
        slider.performTouchInput {
            swipe(center, center + Offset(0f, -320f), durationMillis = 300)
        }

        compose.runOnIdle {
            assertTrue("the parent scrolls", scrollState.value > 0)
            assertEquals(6f, sliderValue.floatValue)
        }
    }

    @Test
    fun tappingASliderSetsItsValue() {
        val sliderValue = mutableFloatStateOf(6f)
        compose.setContent {
            CapTheme {
                CapSlider(
                    label = "Width",
                    value = sliderValue.floatValue,
                    range = 0f..20f,
                    step = 1f,
                    onValueChange = { sliderValue.floatValue = it },
                )
            }
        }

        compose
            .onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
            .performTouchInput {
                click(Offset(visibleSize.width * 0.8f, visibleSize.height / 2f))
            }

        compose.runOnIdle { assertEquals(16f, sliderValue.floatValue) }
    }

    @Test
    fun draggingASliderHorizontallySetsItsValue() {
        val sliderValue = mutableFloatStateOf(6f)
        compose.setContent {
            CapTheme {
                CapSlider(
                    label = "Width",
                    value = sliderValue.floatValue,
                    range = 0f..20f,
                    step = 1f,
                    onValueChange = { sliderValue.floatValue = it },
                )
            }
        }

        compose
            .onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
            .performTouchInput {
                swipe(center, center + Offset(visibleSize.width * 0.3f, 0f), durationMillis = 300)
            }

        compose.runOnIdle { assertTrue(sliderValue.floatValue > 6f) }
    }

    @Test
    fun annotationSwatchesStayInsideAThreeSixtyDpGallery() {
        compose.setContent {
            CapTheme(darkTheme = true) {
                Box(Modifier.width(328.dp).testTag("samples")) { PanelSamples() }
            }
        }

        val panel = compose.onNodeWithTag("samples").fetchSemanticsNode().boundsInRoot
        val density =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .resources
                .displayMetrics
                .density
        val fullWidth = 44f * density - 1f
        for (label in listOf("Blue", "Sky", "Yellow", "Orange", "Green", "White", "Black")) {
            val node = compose.onNode(hasContentDescription(label)).fetchSemanticsNode()
            val bounds = node.boundsInRoot
            assertTrue("$label starts outside the panel", bounds.left >= panel.left - 0.5f)
            assertTrue("$label ends outside the panel", bounds.right <= panel.right + 0.5f)
            assertTrue("$label is squeezed to ${node.size.width}px", node.size.width >= fullWidth)
        }
    }

    @Test
    fun aSheetTakesTheStatusBarIconsOfWhatIsBehindIt() {
        val ground = StatusBarGround()
        var dark by mutableStateOf(false)
        lateinit var sheet: Window
        compose.setContent {
            CompositionLocalProvider(LocalStatusBarGround provides ground) {
                CapTheme(darkTheme = dark) {
                    SystemBarIcons(darkStatusBar = true)
                    CapSheet(onDismiss = {}, title = "Share") {
                        sheet = sheetWindow()
                        Text("Copy link")
                    }
                }
            }
        }

        compose.onNodeWithText("Copy link").assertIsDisplayed()
        compose.runOnIdle {
            assertFalse(sheet.insetsController().isAppearanceLightStatusBars)
            assertTrue(sheet.insetsController().isAppearanceLightNavigationBars)
            ground.pageIsLight = true
        }
        compose.runOnIdle {
            assertTrue(sheet.insetsController().isAppearanceLightStatusBars)
            ground.pageIsLight = false
            dark = true
        }
        compose.runOnIdle {
            assertFalse(sheet.insetsController().isAppearanceLightStatusBars)
            assertFalse(sheet.insetsController().isAppearanceLightNavigationBars)
        }
    }

    @Test
    fun aSheetThatReachesTheTopSetsTheIconsForItselfAndForOneOverIt() {
        val ground = StatusBarGround().apply { pageIsLight = false }
        var question by mutableStateOf(false)
        var covered by mutableStateOf(true)
        lateinit var tall: Window
        lateinit var over: Window
        compose.runOnUiThread { compose.activity.enableEdgeToEdge() }
        compose.setContent {
            CompositionLocalProvider(LocalStatusBarGround provides ground) {
                CapTheme(darkTheme = false) {
                    CapSheet(onDismiss = {}, title = "Share") {
                        tall = sheetWindow()
                        Spacer(Modifier.height(if (covered) 2000.dp else 100.dp))
                    }
                    if (question) {
                        CapSheet(onDismiss = {}, title = "Sure?") {
                            over = sheetWindow()
                            Text("Copy link")
                        }
                    }
                }
            }
        }

        compose.runOnIdle {
            assertTrue(tall.insetsController().isAppearanceLightStatusBars)
            question = true
        }
        compose.onNodeWithText("Copy link").assertIsDisplayed()
        compose.runOnIdle {
            assertTrue(over.insetsController().isAppearanceLightStatusBars)
            covered = false
        }
        compose.runOnIdle { assertFalse(over.insetsController().isAppearanceLightStatusBars) }
    }

    @Test
    fun whatScrollsUpInASheetFadesBeforeItsHandle() {
        compose.setContent {
            CapTheme(darkTheme = false) {
                CapSheet(onDismiss = {}, Modifier.testTag("sheet"), contentPadding = NoPadding) {
                    Spacer(Modifier.fillMaxWidth().height(2000.dp).background(Color.Black))
                }
            }
        }
        val sheet = compose.onNodeWithTag("sheet")
        sheet.performTouchInput {
            swipe(Offset(centerX, height * 0.7f), Offset(centerX, height * 0.4f), 400)
        }

        val pixels = sheet.captureToImage().toPixelMap()
        val density = compose.activity.resources.displayMetrics.density
        fun grey(dp: Float) = pixels[pixels.width / 4, (dp * density).toInt()].red
        val top =
            (0 until pixels.height).first { pixels[pixels.width / 4, it].red < 0.98f } / density
        assertTrue("Starts at $top dp", top >= 20f)
        assertTrue(grey(top + 12f) in 0.2f..0.8f)
        assertEquals(0f, grey(top + 28f), 0.02f)
    }

    @Test
    fun anOpenSheetComesBackAfterTheScreenIsRebuilt() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            CapTheme { CapSheet(onDismiss = {}, title = "Share") { Text("Copy link") } }
        }
        compose.onNodeWithText("Copy link").assertIsDisplayed()

        restoration.emulateSavedInstanceStateRestore()

        compose.onNodeWithText("Copy link").assertIsDisplayed()
    }

    @Test
    fun aQuestionPutsWhatItDoesAboveTheOneWayToSayNo() {
        var asking by mutableStateOf(true)
        var acted = 0
        compose.setContent {
            CapTheme {
                if (asking) {
                    CapConfirm(
                        title = "Sign out?",
                        body = "Your Caps stay in your account.",
                        act = "Sign out",
                        onAct = {
                            assertFalse(asking)
                            acted++
                        },
                        onDismiss = { asking = false },
                    )
                }
            }
        }
        val act = compose.onNodeWithText("Sign out")
        val leave = compose.onNodeWithText("Cancel")
        assertTrue(act.getBoundsInRoot().bottom < leave.getBoundsInRoot().top)

        leave.performClick()
        compose.runOnIdle {
            assertFalse(asking)
            assertEquals(0, acted)
            asking = true
        }
        act.performClick()
        compose.runOnIdle {
            assertFalse(asking)
            assertEquals(1, acted)
        }
    }

    @Test
    fun aToastStandsOnTheBarAtTheBottom() {
        val scope = CoroutineScope(Dispatchers.Main)
        val toasts = ToastCenter(scope)
        val floor = ToastFloor()
        var barred by mutableStateOf(true)
        var undone = false
        compose.runOnUiThread { compose.activity.enableEdgeToEdge() }
        compose.setContent {
            CapTheme {
                CompositionLocalProvider(LocalToastFloor provides floor) {
                    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.BottomCenter) {
                        if (barred) {
                            Box(
                                Modifier.toastsStandHere()
                                    .fillMaxWidth()
                                    .height(120.dp)
                                    .testTag("bar")
                            )
                        }
                        ToastHost(toasts)
                    }
                }
            }
        }
        compose.runOnUiThread {
            toasts.show(
                "Cap deleted",
                CapIcons.Delete,
                action = Toast.Action("Undo") { undone = true },
            )
        }

        val bar = compose.onNodeWithTag("bar").getUnclippedBoundsInRoot()
        val undo = compose.onNodeWithText("Undo")
        val onTheBar = undo.getUnclippedBoundsInRoot().bottom
        assertTrue(onTheBar <= bar.top && onTheBar > bar.top - 40.dp)

        barred = false
        val alone = undo.getUnclippedBoundsInRoot().bottom
        assertTrue(alone > bar.top && alone < bar.bottom)

        undo.performClick()
        compose.runOnIdle { assertTrue(undone) }
        scope.cancel()
    }
}

private val NoPadding = PaddingValues(0.dp)

@Composable
private fun sheetWindow(): Window =
    generateSequence<Any>(LocalView.current) { (it as? View)?.parent }
        .filterIsInstance<DialogWindowProvider>()
        .first()
        .window

private fun Window.insetsController() = WindowCompat.getInsetsController(this, decorView)
