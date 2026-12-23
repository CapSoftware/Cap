package so.cap.mobile

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import java.util.UUID
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapAlert
import so.cap.mobile.designsystem.CapAnnotationColors
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapChoiceRow
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapField
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapListGroup
import so.cap.mobile.designsystem.CapListRow
import so.cap.mobile.designsystem.CapMediaTheme
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuDivider
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapScreen
import so.cap.mobile.designsystem.CapSegmented
import so.cap.mobile.designsystem.CapSheet
import so.cap.mobile.designsystem.CapSheetDetents
import so.cap.mobile.designsystem.CapSlider
import so.cap.mobile.designsystem.CapSwitch
import so.cap.mobile.designsystem.CapSwitchRow
import so.cap.mobile.designsystem.CapTabs
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapToast
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.CapWallpaperColors
import so.cap.mobile.designsystem.capTime
import so.cap.mobile.designsystem.drawCapHand

@Composable
fun FoundationSamples() {
    val colors = CapTheme.colors
    Image(painterResource(CapTheme.lockup), "Cap", Modifier.height(28.dp))
    Text(capTime("0:00"), style = CapType.idleClock)
    Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
        Text(capTime("10:08"), Modifier.alignByBaseline(), style = CapType.metric)
        Text(capTime("4:32"), Modifier.alignByBaseline(), style = CapType.mediaTime)
        Text(capTime("0:07"), Modifier.alignByBaseline(), style = CapType.clock)
    }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text("Library", style = CapType.libraryTitle)
        Text("Your recording", style = CapType.opening)
        Text("Nothing here yet", style = CapType.section)
        Text("Microphone", style = CapType.panelHeading)
        Text("Share this Cap", style = CapType.heading)
        Text("Product update, week 51", style = CapType.rowTitle)
        Text(
            "Reading: the transcript follows the hand, one sentence at a time.",
            style = CapType.reading,
        )
        Text("Body: everything you read once.", style = CapType.bodyText)
        Text("Control: anything you press.", style = CapType.control)
        Text(
            "Secondary: 2 hours ago, 120 views",
            color = colors.onCanvasSecondary,
            style = CapType.secondary,
        )
        Text("Caption: saved on this phone", color = colors.success, style = CapType.caption)
        Text("Label", color = colors.warning, style = CapType.label)
        Text(capTime("0:08"), color = colors.link, style = CapType.timeLink)
        Text("“Which click?”", style = CapType.quote)
    }
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        TokenChip("Canvas", colors.canvas)
        TokenChip("Panel", colors.panel)
        TokenChip("Fill", colors.quietFill)
        TokenChip("Line", colors.hairline)
        TokenChip("Muted", colors.mutedControl)
        TokenChip("Action", colors.action)
        TokenChip("Link", colors.link)
        TokenChip("Time", colors.playhead)
        TokenChip("Viewer", colors.viewer)
        TokenChip("Tray", colors.tray)
    }
}

@Composable
fun IconSamples() {
    val icons = remember {
        CapIcons::class
            .java
            .declaredMethods
            .filter { it.returnType == Int::class.javaPrimitiveType && it.name.startsWith("get") }
            .sortedBy { it.name }
            .map { it.invoke(CapIcons) as Int }
    }
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        icons.forEach { Icon(painterResource(it), null, Modifier.size(24.dp)) }
    }
}

@Composable
private fun TokenChip(label: String, color: Color) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Box(
            Modifier.size(40.dp)
                .background(CapTheme.colors.hairline, RoundedCornerShape(12.dp))
                .padding(1.dp)
                .background(color, RoundedCornerShape(11.dp))
        )
        Text(label, style = CapType.label)
    }
}

@Composable
fun ControlSamples() {
    var on by remember { mutableStateOf(true) }
    var mode by remember { mutableStateOf("Instant") }
    var tab by remember { mutableIntStateOf(0) }
    var width by remember { mutableFloatStateOf(6f) }
    var zoom by remember { mutableFloatStateOf(0.4f) }
    CapSegmented(listOf("Instant", "Studio", "Screenshot"), mode, { mode = it })
    CapSegmented(listOf("On", "Off"), if (on) "On" else "Off", { on = it == "On" })
    CapTabs(listOf("Comments", "Transcript", "Summary"), tab, { tab = it })
    Row(
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CapSwitch(on, { on = it }, contentDescription = "Camera")
        CapSwitch(!on, { on = !it }, contentDescription = "Microphone")
        CapSwitch(on, {}, enabled = false, contentDescription = "Unavailable")
    }
    CapSlider("Width", width, { width = it }, range = 0f..20f, step = 1f)
    CapSlider("Zoom", zoom, { zoom = it }, valueText = "${(zoom * 100).toInt()}%")
    CapSlider("Balance", 0.3f, {}, range = -1f..1f, valueText = "+30")
    CapSlider("Unavailable", 0.5f, {}, valueText = "50%", enabled = false)
}

@Composable
fun ListSamples() {
    var microphone by remember { mutableStateOf(true) }
    var quality by remember { mutableIntStateOf(0) }
    CapListGroup(title = "Recording", footer = "Used the next time you record.") {
        CapListRow("Folder", icon = CapIcons.Folder, value = "Personal", onClick = {})
        CapSwitchRow("Microphone", microphone, { microphone = it }, icon = CapIcons.Mic)
        CapSwitchRow(
            "Camera",
            false,
            {},
            icon = CapIcons.Camera,
            detail = "Allow the camera in Settings first",
            enabled = false,
        )
        CapListRow("Version", value = "0.4.2")
    }
    CapListGroup {
        CapChoiceRow("1080p", quality == 0, { quality = 0 }, detail = "Best for most Caps")
        CapChoiceRow("4K", quality == 1, { quality = 1 }, detail = "Four times the size")
        CapListRow("Delete account", icon = CapIcons.Delete, onClick = {}, chevron = false)
    }
}

@Composable
fun FloatingSamples(toasts: ToastCenter) {
    var menu by remember { mutableStateOf(false) }
    var sheet by remember { mutableStateOf(false) }
    var tall by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf(false) }
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Box {
            CapButton(
                "Open menu",
                { menu = true },
                style = CapButtonStyle.Quiet,
                size = CapButtonSize.Medium,
            )
            CapMenu(menu, { menu = false }) {
                CapMenuItem("Rename", { menu = false }, icon = CapIcons.Edit)
                CapMenuItem("Move", { menu = false }, icon = CapIcons.Folder, detail = "Personal")
                CapMenuItem("Newest first", { menu = false }, icon = CapIcons.Sort, selected = true)
                CapMenuDivider()
                CapMenuItem(
                    "Delete",
                    {
                        menu = false
                        toasts.show(
                            "Cap deleted",
                            CapIcons.Delete,
                            action = Toast.Action("Undo") { toasts.show("Cap restored") },
                        )
                    },
                    icon = CapIcons.Delete,
                )
            }
        }
        CapButton(
            "Open sheet",
            { sheet = true },
            style = CapButtonStyle.Quiet,
            size = CapButtonSize.Medium,
        )
        CapButton(
            "Open tall sheet",
            { tall = true },
            style = CapButtonStyle.Quiet,
            size = CapButtonSize.Medium,
        )
        CapButton(
            "Ask first",
            { deleting = true },
            style = CapButtonStyle.Quiet,
            size = CapButtonSize.Medium,
        )
        CapButton(
            "Rename",
            { renaming = true },
            style = CapButtonStyle.Quiet,
            size = CapButtonSize.Medium,
        )
    }
    if (deleting) {
        CapAlert(
            title = "Delete this Cap?",
            confirm = "Delete",
            onConfirm = { deleting = false },
            onDismiss = { deleting = false },
            body = "Its link stops working for everyone. You can't undo this.",
            destructive = true,
        )
    }
    if (renaming) {
        val name = rememberTextFieldState("Product update, week 51")
        CapAlert(
            title = "Rename Cap",
            confirm = "Save",
            onConfirm = { renaming = false },
            onDismiss = { renaming = false },
            confirmEnabled = name.text.isNotBlank(),
        ) {
            CapField(name, "Name", showsLabel = false, clearable = true, takesFocus = true)
        }
    }
    if (sheet) {
        CapSheet({ sheet = false }, title = "Share this Cap") {
            CapListGroup {
                CapListRow("Copy link", icon = CapIcons.Link, onClick = { close() })
                CapListRow("Copy link at 0:08", icon = CapIcons.Clock, onClick = { close() })
                CapListRow("Send to an app", icon = CapIcons.Share, onClick = { close() })
            }
            CapButton("Export video", { close() }, Modifier.fillMaxWidth().padding(top = 16.dp))
        }
    }
    if (tall) {
        CapSheet(
            { tall = false },
            title = "Pick a folder",
            detents = CapSheetDetents.HalfAndFull,
        ) {
            CapListGroup {
                repeat(24) { index ->
                    CapListRow(
                        "Folder ${index + 1}",
                        icon = CapIcons.Folder,
                        onClick = { close() },
                        chevron = false,
                    )
                }
            }
        }
    }
    CapToast(
        Toast(UUID(0, 1), "Link to 0:08 copied", CapIcons.Link, Toast.Style.Success),
        onDismiss = {},
    )
    CapToast(
        Toast(
            UUID(0, 2),
            "Cap deleted",
            CapIcons.Delete,
            Toast.Style.Info,
            Toast.Action("Undo") {},
        ),
        onDismiss = {},
    )
    CapToast(
        Toast(
            UUID(0, 3),
            "You're offline. Cap will send this when you're back.",
            CapIcons.Offline,
            Toast.Style.Error,
        ),
        onDismiss = {},
    )
}

@Composable
fun MediaSamples() {
    CapMediaTheme {
        val colors = CapTheme.colors
        Column(
            Modifier.fillMaxWidth()
                .background(colors.canvas, RoundedCornerShape(CapTheme.groupRadius))
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Text(capTime("1:24"), color = colors.onCanvas, style = CapType.mediaTime)
            Canvas(Modifier.fillMaxWidth().height(56.dp)) {
                drawLine(
                    colors.mutedControl,
                    Offset(0f, size.height - 1.dp.toPx()),
                    Offset(size.width, size.height - 1.dp.toPx()),
                    2.dp.toPx(),
                )
                drawCapHand(Offset(size.width * 0.4f, size.height), size.height, colors.playhead)
            }
            CapSegmented(listOf("9:16", "1:1", "16:9"), "1:1", {})
            CapSlider("Speed", 0.5f, {}, valueText = "1.5x")
            CapListGroup {
                CapListRow("Captions", icon = CapIcons.Captions, value = "English", onClick = {})
                CapSwitchRow("Skip silence", true, {}, icon = CapIcons.Waveform)
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                CapButton("Export", {}, size = CapButtonSize.Medium)
                CapButton(
                    "Discard",
                    {},
                    style = CapButtonStyle.Quiet,
                    size = CapButtonSize.Medium,
                )
                CapIconButton(CapIcons.Undo, "Undo", {})
            }
        }
    }
}

@Composable
fun FieldSamples() {
    Column(verticalArrangement = Arrangement.spacedBy(20.dp)) {
        CapField(
            rememberTextFieldState(),
            "Work email",
            placeholder = "you@company.com",
            hint = "We send you a code. No password needed.",
            icon = CapIcons.Mail,
        )
        CapField(rememberTextFieldState("Product update"), "Title", clearable = true)
        CapField(
            rememberTextFieldState("cap.so/s/nope"),
            "Cap link",
            problem = "That link doesn't open a Cap. Check it and try again.",
            icon = CapIcons.Link,
        )
        CapField(rememberTextFieldState("Lumen"), "Organisation", enabled = false)
    }
}

@Composable
fun PanelSamples() {
    var width by remember { mutableFloatStateOf(6f) }
    var picked by remember { mutableIntStateOf(0) }
    CapPanelScaffold(title = "Arrow", onDone = {}) {
        FlowRow(
            modifier = Modifier.padding(top = 6.dp, bottom = 20.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            listOf("Blue", "Sky", "Yellow", "Orange", "Green", "White", "Black").forEachIndexed {
                index,
                name ->
                CapColorSwatch(
                    name,
                    picked == index,
                    { picked = index },
                    color = CapAnnotationColors.all[index],
                )
            }
        }
        CapSlider("Width", width, { width = it }, range = 0f..20f, step = 1f)
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        CapColorSwatch("Sky wallpaper", true, {}, brush = CapWallpaperColors.skySwatchBrush)
        CapColorSwatch("Dusk", false, {}, brush = CapWallpaperColors.duskSwatchBrush)
        CapColorSwatch("Paper", false, {}, color = CapWallpaperColors.paper)
        CapColorSwatch("Ink", false, {}, color = CapWallpaperColors.ink)
    }
}

@Composable
fun KitScreenSample() {
    val list = rememberLazyListState()
    CapScreen(
        title = "Settings",
        onBack = {},
        large = true,
        scrollState = list,
        actions = { CapIconButton(CapIcons.Search, "Search", {}) },
    ) { padding ->
        LazyColumn(
            state = list,
            contentPadding = padding,
            modifier = Modifier.padding(horizontal = CapTheme.compactMargin),
            verticalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            items(4) { ListSamplesColumn() }
        }
    }
}

@Composable
private fun ListSamplesColumn() {
    Column(verticalArrangement = Arrangement.spacedBy(24.dp)) { ListSamples() }
}
