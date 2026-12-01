// wins <pid>: on-screen windows of <pid>: id layer x y w h name
import CoreGraphics
import Foundation
let pid = Int32(CommandLine.arguments[1]) ?? 0
let list = (CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]]) ?? []
for w in list {
    guard let owner = w[kCGWindowOwnerPID as String] as? Int32, owner == pid || pid == 0 else { continue }
    let id = w[kCGWindowNumber as String] as? Int ?? 0
    let layer = w[kCGWindowLayer as String] as? Int ?? 0
    let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
    let x = b["X"] as? Double ?? 0, y = b["Y"] as? Double ?? 0, ww = b["Width"] as? Double ?? 0, hh = b["Height"] as? Double ?? 0
    let name = w[kCGWindowName as String] as? String ?? ""
    let ownerName = w[kCGWindowOwnerName as String] as? String ?? ""
    print("\(id) \(layer) \(Int(x)) \(Int(y)) \(Int(ww)) \(Int(hh)) \(owner) \(ownerName) | \(name)")
}
