// axpoke <log>: an accessibility client on purpose. Every 0.5 s, for each running cap-gpui process, read the
// app's AXFocusedUIElement and AXWindows (the first read activates the app's accesskit tree). Logs, per pid, the
// first read's AXError (0 = attached) so the run shows the client really attached.
import ApplicationServices
import Foundation

let logPath = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/dev/stdout"
FileManager.default.createFile(atPath: logPath, contents: nil)
let log = FileHandle(forWritingAtPath: logPath)!
func say(_ s: String) { log.write((s + "\n").data(using: .utf8)!) }
say("trusted=\(AXIsProcessTrusted())")
var seen = Set<pid_t>()
while true {
    let out = Pipe()
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/bin/pgrep")
    p.arguments = ["-x", "cap-gpui"]
    p.standardOutput = out
    try? p.run(); p.waitUntilExit()
    let text = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
    for line in text.split(separator: "\n") {
        guard let pid = pid_t(line) else { continue }
        let app = AXUIElementCreateApplication(pid)
        var focused: CFTypeRef?
        let e1 = AXUIElementCopyAttributeValue(app, kAXFocusedUIElementAttribute as CFString, &focused)
        var windows: CFTypeRef?
        let e2 = AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &windows)
        if !seen.contains(pid) {
            seen.insert(pid)
            let n = (windows as? [AnyObject])?.count ?? -1
            say("\(Date().timeIntervalSince1970) pid=\(pid) focused_err=\(e1.rawValue) windows_err=\(e2.rawValue) windows=\(n)")
        }
    }
    usleep(500_000)
}
