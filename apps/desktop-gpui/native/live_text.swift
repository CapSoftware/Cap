import Foundation
import ImageIO
import VisionKit

private final class Outcome: @unchecked Sendable {
    private let lock = NSLock()
    private var text: String?

    func set(_ value: String?) {
        lock.lock()
        text = value
        lock.unlock()
    }

    func get() -> String? {
        lock.lock()
        defer { lock.unlock() }
        return text
    }
}

@_cdecl("cap_live_text_available")
public func capLiveTextAvailable() -> Bool {
    if #available(macOS 13.0, *) {
        return ImageAnalyzer.isSupported
    }
    return false
}

@_cdecl("cap_live_text_read")
public func capLiveTextRead(
    _ path: UnsafePointer<CChar>,
    _ language: UnsafePointer<CChar>?,
    _ timeoutMs: UInt32
) -> UnsafeMutablePointer<CChar>? {
    guard #available(macOS 13.0, *) else {
        return nil
    }
    let url = URL(fileURLWithPath: String(cString: path))
    let locales = language.map { [String(cString: $0)] } ?? []
    let decoded: CGImage?
    if Thread.isMainThread, url.pathExtension.lowercased() == "png",
        let source = CGImageSourceCreateWithURL(url as CFURL, nil),
        let info = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
        let width = info[kCGImagePropertyPixelWidth] as? Int,
        let height = info[kCGImagePropertyPixelHeight] as? Int,
        width > 0, height > 0, width <= 16_000_000 / height
    {
        decoded = CGImageSourceCreateImageAtIndex(source, 0, nil)
    } else {
        decoded = nil
    }
    let outcome = Outcome()
    let done = DispatchSemaphore(value: 0)
    let task = Task { @MainActor in
        defer { done.signal() }
        var configuration = ImageAnalyzer.Configuration([.text])
        configuration.locales = locales
        let analyzer = ImageAnalyzer()
        let analysis: ImageAnalysis?
        if let decoded {
            analysis = try? await analyzer.analyze(
                decoded, orientation: .up, configuration: configuration)
        } else {
            analysis = try? await analyzer.analyze(
                imageAt: url, orientation: .up, configuration: configuration)
        }
        outcome.set(analysis?.transcript)
    }
    let deadline = DispatchTime.now() + .milliseconds(Int(timeoutMs))
    if Thread.isMainThread {
        while done.wait(timeout: .now()) == .timedOut {
            if DispatchTime.now() >= deadline {
                task.cancel()
                return nil
            }
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
        }
    } else if done.wait(timeout: deadline) == .timedOut {
        task.cancel()
        return nil
    }
    guard let text = outcome.get() else {
        return nil
    }
    return strdup(text)
}

@_cdecl("cap_live_text_free")
public func capLiveTextFree(_ text: UnsafeMutablePointer<CChar>?) {
    free(text)
}
