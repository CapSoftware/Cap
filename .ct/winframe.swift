// winframe <pid>: "x y w h" (screen points) of that process's largest normal window, then the
// main display's width in points. winframe key <pid> escape|return: post that key to the process.
import AppKit
import CoreGraphics

let args = CommandLine.arguments
if args.count > 3 && args[1] == "key" {
    let pid = pid_t(args[2])!
    let code: CGKeyCode = args[3] == "escape" ? 53 : 36
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)!
        e.postToPid(pid)
        usleep(50_000)
    }
    print("posted", args[3])
    exit(0)
}
let pid = Int(args[1])!
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
var best: CGRect?
for w in list {
    guard (w[kCGWindowOwnerPID as String] as? Int) == pid,
          (w[kCGWindowLayer as String] as? Int) == 0,
          let b = w[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
    let r = CGRect(x: b["X"]!, y: b["Y"]!, width: b["Width"]!, height: b["Height"]!)
    if best == nil || r.width * r.height > best!.width * best!.height { best = r }
}
guard let r = best else { print("none"); exit(1) }
print(Int(r.minX), Int(r.minY), Int(r.width), Int(r.height), Int(CGDisplayBounds(CGMainDisplayID()).width))
