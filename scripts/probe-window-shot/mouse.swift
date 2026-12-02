import CoreGraphics
import Foundation

// mouse center <owner>   prints "x y" of the owner's frontmost normal window
// mouse move <x> <y>
// mouse click <x> <y>
let args = CommandLine.arguments
func post(_ type: CGEventType, _ point: CGPoint) {
    CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?
        .post(tap: .cghidEventTap)
}
switch args[1] {
case "center":
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
        as? [[String: Any]] ?? []
    for window in list {
        guard (window[kCGWindowOwnerName as String] as? String) == args[2],
              (window[kCGWindowLayer as String] as? Int) == 0,
              let dict = window[kCGWindowBounds as String] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: dict as CFDictionary),
              rect.width > 100, rect.height > 100 else { continue }
        print("\(Int(rect.midX)) \(Int(rect.midY))")
        exit(0)
    }
    exit(1)
case "move":
    post(.mouseMoved, CGPoint(x: Double(args[2])!, y: Double(args[3])!))
case "click":
    let point = CGPoint(x: Double(args[2])!, y: Double(args[3])!)
    post(.mouseMoved, point)
    usleep(150_000)
    post(.leftMouseDown, point)
    usleep(80_000)
    post(.leftMouseUp, point)
default:
    exit(2)
}
