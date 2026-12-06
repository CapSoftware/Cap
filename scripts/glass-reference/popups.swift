// Captures macOS's own pop-up buttons as the reference for Cap's selects:
// NSPopUpButton at every control size, closed and open with a hovered row,
// plus the grouped-form picker System Settings draws, in light and dark.
// Each control's frame and font, and each menu's size, print as JSON lines.
//
//   swiftc -O popups.swift -o popups && ./popups <out dir>
//
// `screencapture -l` of this process's own window includes its open menu, so
// no Screen Recording grant is needed.

import AppKit
import SwiftUI

let out = URL(fileURLWithPath: CommandLine.arguments.dropFirst().first ?? "popups")
try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

let titles = ["Instant", "Studio", "Screenshot", "Recording settings"]

func log(_ dict: [String: Any]) {
    if let data = try? JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys]),
       let line = String(data: data, encoding: .utf8) { print(line); fflush(stdout) }
}

func pump(_ seconds: TimeInterval) { RunLoop.current.run(until: Date().addingTimeInterval(seconds)) }

func capture(_ window: NSWindow, _ name: String) {
    let task = Process()
    task.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    task.arguments = ["-x", "-o", "-l\(window.windowNumber)", out.appendingPathComponent("\(name).png").path]
    try? task.run()
    task.waitUntilExit()
}

func movePointer(to point: NSPoint) {
    let height = NSScreen.screens[0].frame.height
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
            mouseCursorPosition: CGPoint(x: point.x, y: height - point.y), mouseButton: .left)?
        .post(tap: .cghidEventTap)
}

struct GroupedForm: View {
    @State var mode = "Studio"
    @State var on = true
    var body: some View {
        Form {
            Section("General") {
                Toggle("Open at login", isOn: $on)
                Picker("Default mode", selection: $mode) {
                    ForEach(titles, id: \.self) { Text($0).tag($0) }
                }
                Picker("Disabled", selection: $mode) {
                    ForEach(titles, id: \.self) { Text($0).tag($0) }
                }.disabled(true)
            }
        }
        .formStyle(.grouped)
    }
}

func popUp(_ size: NSControl.ControlSize) -> NSPopUpButton {
    let button = NSPopUpButton(frame: .zero, pullsDown: false)
    button.controlSize = size
    button.font = NSFont.systemFont(ofSize: NSFont.systemFontSize(for: size))
    button.addItems(withTitles: titles)
    button.selectItem(at: 1)
    button.sizeToFit()
    return button
}

func describe(_ button: NSPopUpButton, _ name: String, in window: NSWindow) {
    let frame = button.convert(button.bounds, to: nil)
    log(["kind": "control", "name": name, "controlSize": button.controlSize.rawValue,
         "x": frame.origin.x, "y": window.contentView!.bounds.height - frame.maxY,
         "w": frame.width, "h": frame.height, "font": button.font?.pointSize ?? 0])
}

func openAndCapture(_ button: NSPopUpButton, _ name: String, hover row: Int) {
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.9) {
        let menu = button.menu!
        log(["kind": "menu", "name": name, "w": menu.size.width, "h": menu.size.height,
             "items": menu.items.count, "font": menu.font.pointSize])
        let frame = button.window!.convertToScreen(button.convert(button.bounds, to: nil))
        let rowHeight = menu.size.height / CGFloat(menu.items.count)
        movePointer(to: NSPoint(x: frame.midX,
                                y: frame.midY - CGFloat(row - button.indexOfSelectedItem) * rowHeight))
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) {
            capture(button.window!, "\(name)-open")
            menu.cancelTracking()
        }
    }
    button.performClick(nil)
    pump(0.4)
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
app.finishLaunching()
app.activate(ignoringOtherApps: true)
pump(1.5)

for (appearance, suffix) in [(NSAppearance.Name.aqua, "light"), (.darkAqua, "dark")] {
    app.appearance = NSAppearance(named: appearance)

    let window = NSWindow(contentRect: NSRect(x: 200, y: 300, width: 620, height: 300),
                          styleMask: [.titled, .closable, .fullSizeContentView],
                          backing: .buffered, defer: false)
    window.title = "Pop-up buttons"
    window.isReleasedWhenClosed = false
    let content = NSView(frame: window.contentRect(forFrameRect: window.frame))
    window.contentView = content
    var sizes: [(String, NSControl.ControlSize)] = [
        ("mini", .mini), ("small", .small), ("regular", .regular), ("large", .large),
    ]
    if #available(macOS 26.0, *) { sizes.append(("extraLarge", .extraLarge)) }
    var y: CGFloat = 230
    var buttons: [String: NSPopUpButton] = [:]
    for (label, size) in sizes {
        let text = NSTextField(labelWithString: label)
        text.frame = NSRect(x: 24, y: y + 4, width: 90, height: 18)
        content.addSubview(text)
        let button = popUp(size)
        button.setFrameOrigin(NSPoint(x: 130, y: y))
        content.addSubview(button)
        let wide = popUp(size)
        wide.setFrameSize(NSSize(width: 220, height: wide.frame.height))
        wide.setFrameOrigin(NSPoint(x: 300, y: y))
        content.addSubview(wide)
        buttons[label] = button
        y -= 46
    }
    let disabled = popUp(.regular)
    disabled.isEnabled = false
    disabled.setFrameOrigin(NSPoint(x: 540 - disabled.frame.width, y: 18))
    content.addSubview(disabled)
    window.center()
    window.makeKeyAndOrderFront(nil)
    app.activate(ignoringOtherApps: true)
    pump(1.5)
    for (label, _) in sizes { describe(buttons[label]!, "\(label)-\(suffix)", in: window) }
    movePointer(to: NSPoint(x: 10, y: 10))
    pump(0.4)
    capture(window, "popups-\(suffix)")
    openAndCapture(buttons["regular"]!, "regular-\(suffix)", hover: 2)
    pump(0.5)
    openAndCapture(buttons["large"]!, "large-\(suffix)", hover: 0)
    pump(0.5)
    window.orderOut(nil)

    let form = NSWindow(contentRect: NSRect(x: 200, y: 200, width: 560, height: 300),
                        styleMask: [.titled, .closable, .fullSizeContentView],
                        backing: .buffered, defer: false)
    form.title = "Settings"
    form.isReleasedWhenClosed = false
    form.contentView = NSHostingView(rootView: GroupedForm())
    form.center()
    form.makeKeyAndOrderFront(nil)
    app.activate(ignoringOtherApps: true)
    pump(2)
    capture(form, "form-\(suffix)")
    form.orderOut(nil)
}
print("wrote \(out.path)")
