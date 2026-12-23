package so.cap.mobile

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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapAnnotationColors
import so.cap.mobile.designsystem.CapColorSwatch
import so.cap.mobile.designsystem.CapEditorToolItem
import so.cap.mobile.designsystem.CapHairline
import so.cap.mobile.designsystem.CapHairlineRow
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapScopeSegmentedControl
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.designsystem.CapSheetScaffold
import so.cap.mobile.designsystem.CapSwitch
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTickSlider
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.CapWallpaperColors
import so.cap.mobile.designsystem.ScreenTitleBlock
import so.cap.mobile.designsystem.capTime

@Composable
fun FoundationSamples() {
    val colors = CapTheme.colors
    Column(
        Modifier.fillMaxWidth().background(colors.canvas).padding(CapTheme.compactMargin),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Image(painterResource(CapTheme.lockup), "Cap", Modifier.padding(10.dp))
        Text("Right here.", style = CapType.opening, color = colors.onCanvas)
        Text("“Which click?”", style = CapType.quote, color = colors.onCanvas)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Icon(painterResource(R.drawable.ic_cap_time_marker), null, tint = colors.playhead)
            Text("0:08", style = CapType.timeLink, color = colors.link)
        }
        Text("Body text", style = CapType.reading, color = colors.onCanvasSecondary)
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            TokenChip("Panel", colors.panel)
            TokenChip("Action", colors.action)
            TokenChip("Focus", colors.focus)
            TokenChip("Viewer", colors.viewer)
        }
    }
    ScreenTitleBlock(
        title = "Screen title",
        description = "15/22 body copy in the secondary colour.",
    )
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(capTime("0:42"), style = CapType.metric)
        Text("64%", color = CapTheme.colors.link, style = CapType.mediaTime)
    }
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        TokenChip("BG", MaterialTheme.colorScheme.background)
        TokenChip("Text", MaterialTheme.colorScheme.onSurface)
        TokenChip("Meta", CapTheme.colors.onCanvasSecondary)
        TokenChip("Line", CapTheme.colors.hairline)
        TokenChip("Fill", CapTheme.colors.quietFill)
        TokenChip("Blue", CapTheme.colors.blue)
    }
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        CapColorSwatch("Sky", true, {}, brush = CapWallpaperColors.skySwatchBrush, size = 48)
        CapColorSwatch("Dusk", false, {}, brush = CapWallpaperColors.duskSwatchBrush, size = 48)
        CapColorSwatch("Paper", false, {}, color = CapWallpaperColors.paper, size = 48)
        CapColorSwatch(
            "Ink",
            false,
            {},
            color = CapWallpaperColors.ink,
            size = 48,
            borderColor = CapWallpaperColors.inkBorder,
        )
    }
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Icon(painterResource(CapIcons.Back), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Close), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Undo), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Redo), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Search), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Folder), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Mic), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Camera), null, Modifier.size(24.dp))
        Icon(
            painterResource(CapIcons.Check),
            null,
            Modifier.size(24.dp),
            tint = CapTheme.colors.blue,
        )
    }
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Icon(painterResource(CapIcons.ChevronRight), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.ChevronDown), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.CameraOff), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.MicOff), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Play), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Pause), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.ArrowUp), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Edit), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Copy), null, Modifier.size(24.dp))
        Icon(painterResource(CapIcons.Share), null, Modifier.size(24.dp))
    }
}

@Composable
private fun TokenChip(label: String, color: Color) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.size(32.dp).background(color, RoundedCornerShape(CapTheme.controlRadius)))
        Text(label, style = CapType.label)
    }
}

@Composable
fun ControlSamples() {
    var switchOn by remember { mutableStateOf(true) }
    var radio by remember { mutableIntStateOf(0) }
    var scope by remember { mutableIntStateOf(0) }
    var width by remember { mutableIntStateOf(6) }
    CapPrimaryButton("Primary action", onClick = {}, modifier = Modifier.fillMaxWidth())
    CapSecondaryButton("Secondary action", onClick = {}, modifier = Modifier.fillMaxWidth())
    CapScopeSegmentedControl(
        options = listOf("Yours", "Team", "Shared"),
        selectedIndex = scope,
        onSelected = { scope = it },
    )
    CapHairlineRow(minHeight = 60.dp, bottomHairline = true) {
        Text("Camera on", style = CapType.control)
        CapSwitch(checked = switchOn, onCheckedChange = { switchOn = it })
    }
    Column {
        CapRadioRow(
            title = "Northpine Studio",
            subtitle = "Member",
            selected = radio == 0,
            onClick = { radio = 0 },
        )
        CapRadioRow(
            title = "Rowan's Caps",
            subtitle = "Personal",
            selected = radio == 1,
            onClick = { radio = 1 },
        )
    }
    CapTickSlider(
        label = "Width",
        value = width,
        range = 0..20,
        onValueChange = { width = it },
    )
}

@Composable
fun PanelSamples() {
    CapPanelScaffold(title = "Arrow", onDone = {}) {
        FlowRow(
            modifier = Modifier.padding(top = 6.dp, bottom = 20.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CapColorSwatch("Blue", true, {}, color = CapAnnotationColors.blue)
            CapColorSwatch("Sky", false, {}, color = CapAnnotationColors.sky)
            CapColorSwatch("Yellow", false, {}, color = CapAnnotationColors.yellow)
            CapColorSwatch("Orange", false, {}, color = CapAnnotationColors.orange)
            CapColorSwatch("Green", false, {}, color = CapAnnotationColors.green)
            CapColorSwatch("White", false, {}, color = CapAnnotationColors.white)
            CapColorSwatch(
                "Black",
                false,
                {},
                color = CapAnnotationColors.black,
                borderColor = CapAnnotationColors.blackBorder,
            )
        }
        CapTickSlider(label = "Width", value = 6, range = 0..20, onValueChange = {})
    }
    Row(
        modifier = Modifier.fillMaxWidth().height(48.dp),
        horizontalArrangement = Arrangement.spacedBy(26.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CapEditorToolItem("Arrow", selected = true, onClick = {})
        CapEditorToolItem("Box", selected = false, onClick = {})
        CapEditorToolItem("Circle", selected = false, onClick = {})
        CapEditorToolItem("Text", selected = false, onClick = {})
    }
    CapSheetScaffold(title = "Share", onDone = {}) {
        Text("1080 × 2400", style = CapType.metric)
        Text(
            "Saved on this phone. Upload it and the link is copied.",
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
        )
        CapPrimaryButton(
            "Upload to Cap and copy the link",
            onClick = {},
            modifier = Modifier.fillMaxWidth().padding(top = 20.dp),
        )
    }
    Column {
        CapHairline()
        Box(
            Modifier.fillMaxWidth()
                .height(20.dp)
                .background(Brush.verticalGradient(CapWallpaperColors.sky))
        )
    }
}
