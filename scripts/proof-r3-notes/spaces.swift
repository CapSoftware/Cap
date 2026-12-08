// spaces add|remove|dump: add or remove a desktop through Mission Control's AX tree.
import AppKit
import ApplicationServices

func attr(_ el: AXUIElement, _ a: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(el, a as CFString, &v) == .success ? v : nil
}
func s(_ el: AXUIElement, _ a: String) -> String { (attr(el, a) as? String) ?? "" }
func actions(_ el: AXUIElement) -> [String] {
    var v: CFArray?
    AXUIElementCopyActionNames(el, &v)
    return (v as? [String]) ?? []
}
func walk(_ el: AXUIElement, _ d: Int, _ visit: (AXUIElement, Int) -> Bool) -> Bool {
    if visit(el, d) { return true }
    if d > 10 { return false }
    for c in (attr(el, kAXChildrenAttribute) as? [AXUIElement]) ?? [] {
        if walk(c, d + 1, visit) { return true }
    }
    return false
}

let cmd = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "dump"
guard let dock = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.dock").first else { exit(2) }
let app = AXUIElementCreateApplication(dock.processIdentifier)
NSWorkspace.shared.open(URL(fileURLWithPath: "/System/Applications/Mission Control.app"))
usleep(2_500_000)
var done = false
_ = walk(app, 0) { el, d in
    let role = s(el, kAXRoleAttribute), desc = s(el, kAXDescriptionAttribute), title = s(el, kAXTitleAttribute), ident = s(el, kAXIdentifierAttribute)
    if cmd == "dump" {
        print(String(repeating: " ", count: d) + "\(role) id=\(ident) title=\(title) desc=\(desc) actions=\(actions(el))")
        return false
    }
    if cmd == "add" && role == "AXButton" && (ident == "_SpacesAddButton" || ident == "mc.spaces.add" || desc.lowercased().contains("add desktop")) {
        print("press add: \(ident) \(desc) -> \(AXUIElementPerformAction(el, kAXPressAction as CFString).rawValue)")
        done = true
        return true
    }
    if cmd == "remove" && role == "AXButton" && title == "Desktop 2" {
        let acts = actions(el)
        print("desktop 2 actions: \(acts)")
        if let rm = acts.first(where: { $0.lowercased().contains("remove") }) {
            print("remove -> \(AXUIElementPerformAction(el, rm as CFString).rawValue)")
            done = true
        }
        return true
    }
    return false
}
usleep(1_200_000)
// Leave Mission Control.
let src = CGEventSource(stateID: .hidSystemState)
CGEvent(keyboardEventSource: src, virtualKey: 53, keyDown: true)?.post(tap: .cghidEventTap)
CGEvent(keyboardEventSource: src, virtualKey: 53, keyDown: false)?.post(tap: .cghidEventTap)
usleep(800_000)
print(done ? "DONE" : "NOT-FOUND")
