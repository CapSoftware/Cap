// s3upd-mac: scratch-only driver for the update-dialog rows on hosted macOS (S3 test, never in a PR).
//   press <pid> <label>   AXPress the first element of the app whose title or description is <label>
//   dialogs <pid>         one line per window of the app: its title and every static text in it
import Cocoa
import ApplicationServices

let args = CommandLine.arguments
func fail(_ message: String) -> Never { FileHandle.standardError.write((message + "\n").data(using: .utf8)!); exit(1) }
func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}
func children(_ element: AXUIElement) -> [AXUIElement] { (attribute(element, kAXChildrenAttribute) as? [AXUIElement]) ?? [] }
func label(_ element: AXUIElement) -> String? {
    for name in [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute] {
        if let text = attribute(element, name) as? String, !text.isEmpty { return text }
    }
    return nil
}
func walk(_ element: AXUIElement, depth: Int = 0, _ visit: (AXUIElement) -> Bool) -> Bool {
    if visit(element) { return true }
    guard depth < 40 else { return false }
    for child in children(element) where walk(child, depth: depth + 1, visit) { return true }
    return false
}
guard args.count > 2, let pid = Int32(args[2]) else { fail("usage: press <pid> <label> | dialogs <pid>") }
let app = AXUIElementCreateApplication(pid)
switch args[1] {
case "press":
    guard args.count > 3 else { fail("press <pid> <label>") }
    let wanted = args[3]
    var found: AXUIElement?
    var pressed = false
    _ = walk(app) { element in
        guard label(element) == wanted else { return false }
        found = element
        pressed = AXUIElementPerformAction(element, kAXPressAction as CFString) == .success
        return pressed
    }
    if !pressed, let element = found,
       let position = attribute(element, kAXPositionAttribute), let size = attribute(element, kAXSizeAttribute) {
        // AXPress refused (an NSAlert in its modal loop does this): click the element's centre instead.
        var origin = CGPoint.zero, extent = CGSize.zero
        AXValueGetValue(position as! AXValue, .cgPoint, &origin)
        AXValueGetValue(size as! AXValue, .cgSize, &extent)
        let centre = CGPoint(x: origin.x + extent.width / 2, y: origin.y + extent.height / 2)
        for type in [CGEventType.leftMouseDown, .leftMouseUp] {
            CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: centre, mouseButton: .left)?.post(tap: .cghidEventTap)
            usleep(80_000)
        }
        print("clicked \(wanted) at \(Int(centre.x)),\(Int(centre.y))")
    } else {
        print(pressed ? "pressed \(wanted)" : "no \(wanted)")
    }
case "dialogs":
    for window in (attribute(app, kAXWindowsAttribute) as? [AXUIElement]) ?? [] {
        var texts: [String] = []
        _ = walk(window) { element in
            if (attribute(element, kAXRoleAttribute) as? String) == (kAXStaticTextRole as String), let text = label(element) { texts.append(text) }
            if (attribute(element, kAXRoleAttribute) as? String) == (kAXButtonRole as String), let text = label(element) { texts.append("[\(text)]") }
            return false
        }
        print("window \"\(label(window) ?? "")\": \(texts.joined(separator: " | "))")
    }
default:
    fail("usage: press <pid> <label> | dialogs <pid>")
}
