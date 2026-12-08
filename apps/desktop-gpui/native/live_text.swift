// Live Text reads an image in the system's media analysis service, whose
// models come compiled with macOS, so its first read in an app is as quick as
// any other. Vision's own text recognition compiles its model for each app
// on first use instead (about 25 s on an M4).

import Foundation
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

/// The text Live Text reads in the image at `path`, as a C string the caller
/// frees with `cap_live_text_free`, or null when Live Text is not available,
/// fails, or takes longer than `timeout_ms`. `language` is a BCP 47 code, or
/// null to let it detect the language. The analysis finishes on the main
/// thread, so this must be called from another one.
@_cdecl("cap_live_text_read")
public func capLiveTextRead(
    _ path: UnsafePointer<CChar>,
    _ language: UnsafePointer<CChar>?,
    _ timeoutMs: UInt32
) -> UnsafeMutablePointer<CChar>? {
    guard #available(macOS 13.0, *), ImageAnalyzer.isSupported else {
        return nil
    }
    let url = URL(fileURLWithPath: String(cString: path))
    let locales = language.map { [String(cString: $0)] } ?? []
    let outcome = Outcome()
    let done = DispatchSemaphore(value: 0)
    Task.detached {
        defer { done.signal() }
        var configuration = ImageAnalyzer.Configuration([.text])
        configuration.locales = locales
        do {
            let analysis = try await ImageAnalyzer().analyze(
                imageAt: url, orientation: .up, configuration: configuration)
            outcome.set(analysis.transcript)
        } catch {
            outcome.set(nil)
        }
    }
    if done.wait(timeout: .now() + .milliseconds(Int(timeoutMs))) == .timedOut {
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
