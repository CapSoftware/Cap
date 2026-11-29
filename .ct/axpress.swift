// axpress <app name|pid:N> list | frame | <title or description substring> [focus]
// frame: every window's title and its x y w h (top-left screen points).
// list: windows and their buttons/text fields (role, title, description). Otherwise AXPress (or focus) the first match.
import AppKit
import ApplicationServices

let args = CommandLine.arguments
let byPid = args[1].hasPrefix("pid:") ? pid_t(args[1].dropFirst(4)) : nil
guard let app = NSWorkspace.shared.runningApplications.first(where: { byPid != nil ? $0.processIdentifier == byPid! : $0.localizedName == args[1] }) else {
    print("no app"); exit(1)
}
let root = AXUIElementCreateApplication(app.processIdentifier)

func attr(_ el: AXUIElement, _ name: String) -> AnyObject? {
    var v: AnyObject?
    return AXUIElementCopyAttributeValue(el, name as CFString, &v) == .success ? v : nil
}
func str(_ el: AXUIElement, _ name: String) -> String { (attr(el, name) as? String) ?? "" }

if args[2] == "frame" {
    for w in (attr(root, kAXWindowsAttribute) as? [AXUIElement]) ?? [] {
        var p = CGPoint.zero, z = CGSize.zero
        if let v = attr(w, kAXPositionAttribute) { AXValueGetValue(v as! AXValue, .cgPoint, &p) }
        if let v = attr(w, kAXSizeAttribute) { AXValueGetValue(v as! AXValue, .cgSize, &z) }
        print("\(str(w, kAXTitleAttribute))|\(Int(p.x)) \(Int(p.y)) \(Int(z.width)) \(Int(z.height))")
    }
    exit(0)
}
if args[2] == "raise" {  // raise <window title substring>: AXRaise that window and make it main
    for w in (attr(root, kAXWindowsAttribute) as? [AXUIElement]) ?? [] where str(w, kAXTitleAttribute).contains(args[3]) {
        AXUIElementSetAttributeValue(w, kAXMainAttribute as CFString, kCFBooleanTrue)
        print("raise", AXUIElementPerformAction(w, kAXRaiseAction as CFString).rawValue); exit(0)
    }
    print("not found"); exit(1)
}
if args[2] == "bframe" {  // bframe <substring>: "x y w h" of the first button whose label has it
    func find(_ el: AXUIElement, _ depth: Int) -> AXUIElement? {
        if depth > 14 { return nil }
        let role = str(el, kAXRoleAttribute)
        let label = [str(el, kAXTitleAttribute), str(el, kAXDescriptionAttribute)].joined(separator: " ")
        let anyRole = args.count > 4 && args[4] == "any"
        if (anyRole || role == "AXButton") && label.localizedCaseInsensitiveContains(args[3]) { return el }
        for c in (attr(el, kAXChildrenAttribute) as? [AXUIElement]) ?? [] { if let f = find(c, depth + 1) { return f } }
        return nil
    }
    for w in (attr(root, kAXWindowsAttribute) as? [AXUIElement]) ?? [] {
        if let b = find(w, 0) {
            var p = CGPoint.zero, z = CGSize.zero
            if let v = attr(b, kAXPositionAttribute) { AXValueGetValue(v as! AXValue, .cgPoint, &p) }
            if let v = attr(b, kAXSizeAttribute) { AXValueGetValue(v as! AXValue, .cgSize, &z) }
            print(Int(p.x), Int(p.y), Int(z.width), Int(z.height)); exit(0)
        }
    }
    print("not found"); exit(1)
}
var found: AXUIElement?
var fallback: AXUIElement?
func walk(_ el: AXUIElement, _ depth: Int) {
    if depth > 14 || found != nil { return }
    let role = str(el, kAXRoleAttribute)
    let label = [str(el, kAXTitleAttribute), str(el, kAXDescriptionAttribute), str(el, kAXPlaceholderValueAttribute)]
        .filter { !$0.isEmpty }.joined(separator: " / ")
    if args[2] == "list" {
        if ["AXWindow", "AXButton", "AXTextField", "AXTextArea", "AXSheet"].contains(role) {
            print(String(repeating: " ", count: depth) + role + " " + label)
        }
    } else if args[2].hasPrefix("role:") {
        if role == String(args[2].dropFirst(5)) { found = el; return }
    } else if !label.isEmpty && label.localizedCaseInsensitiveContains(args[2])
        && ["AXButton", "AXTextField", "AXTextArea", "AXMenuItem", "AXCheckBox", "AXUnknown"].contains(role) {
        // an exact title wins; a substring match is only kept as a fallback
        if label.caseInsensitiveCompare(args[2]) == .orderedSame { found = el; return }
        if fallback == nil { fallback = el }
    }
    for c in (attr(el, kAXChildrenAttribute) as? [AXUIElement]) ?? [] { walk(c, depth + 1) }
}
for w in (attr(root, kAXWindowsAttribute) as? [AXUIElement]) ?? [] { walk(w, 0) }
if args[2] != "list" {
    guard let el = found ?? (args.contains("exact") ? nil : fallback) else { print("not found"); exit(1) }
    if args.count > 3 && args[3] == "focus" {
        print("focus", AXUIElementSetAttributeValue(el, kAXFocusedAttribute as CFString, kCFBooleanTrue).rawValue)
    } else {
        print("press", AXUIElementPerformAction(el, kAXPressAction as CFString).rawValue)
    }
}
