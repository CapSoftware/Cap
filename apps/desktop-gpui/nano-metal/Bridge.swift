import CryptoKit
import Foundation
import Metal

enum CapMetadata: String {
    case index = "8712e74d15ca91873da5223fd8f28f6f89a6a97771228967f6c5cf290a41c108"
    case alignment = "8d9588869cf05c4244e33fd797fafb38677d30ff9fc18f27f50a805d228551f3"
    case vocab = "71fdbd5e26b07d5310d59ab46e3dda6e2bc9f143e9ed21a4c47b14ab1604517e"
}

func capMetadata(_ url: URL, _ expected: CapMetadata) throws -> Data {
    let data = try Data(contentsOf: url)
    guard SHA256.hash(data: data).map({ String(format: "%02x", $0) }).joined() == expected.rawValue else {
        throw EngineError.badModel("Invalid " + url.lastPathComponent)
    }
    return data
}

func capRequire<T>(_ resource: T?) throws -> T {
    guard let resource else { throw EngineError.noGPU }
    return resource
}

func capBuffer(_ device: MTLDevice, _ count: Int, _ options: MTLResourceOptions) throws -> MTLBuffer {
    try capRequire(device.makeBuffer(length: max(count, 16), options: options))
}

// The macOS 15 SDK used by some builders predates the Metal 4 enum cases.
// Keep their SDK values behind the runtime check for macOS 26.
func capCompileOptions() throws -> MTLCompileOptions {
    guard #available(macOS 26, *),
          let version = MTLLanguageVersion(rawValue: 4 << 16) else { throw EngineError.needsMacOS26 }
    let options = MTLCompileOptions()
    options.languageVersion = version
    options.mathMode = .fast
    return options
}

func capNeedsTokenTiming(_ text: String) -> Bool {
    text.unicodeScalars.contains {
        switch $0.value {
        case 0x3040...0x30ff, 0x3400...0x4dbf, 0x4e00...0x9fff, 0xf900...0xfaff, 0x20000...0x323af:
            return true
        default:
            return false
        }
    }
}

@_cdecl("cap_nano_supported")
public func capNanoSupported() -> Bool {
    guard #available(macOS 26, *), let metal4 = MTLGPUFamily(rawValue: 5002) else { return false }
    return autoreleasepool { MTLCreateSystemDefaultDevice()?.supportsFamily(metal4) == true }
}

@_cdecl("cap_nano_load")
public func capNanoLoad(
    _ path: UnsafePointer<CChar>,
    _ failure: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>
) -> UnsafeMutableRawPointer? {
    autoreleasepool {
        do {
            guard capNanoSupported() else { throw EngineError.noGPU }
            let folder = URL(fileURLWithPath: String(cString: path), isDirectory: true)
            let engine = try Engine(folder: folder)
            engine.alignment = (try AlignmentHeads(gpu: engine.gpu, model: engine.model),
                                try AlignmentTokenizer(folder: folder))
            return Unmanaged.passRetained(engine).toOpaque()
        } catch {
            failure.pointee = strdup(error.localizedDescription)
            return nil
        }
    }
}

private struct TimedWords: Encodable {
    let words: [Engine.Word]
    let weakAlignment: Bool
}

@_cdecl("cap_nano_transcribe")
public func capNanoTranscribe(
    _ handle: UnsafeMutableRawPointer,
    _ samples: UnsafePointer<Float>,
    _ count: Int,
    _ language: UnsafePointer<CChar>,
    _ failure: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>
) -> UnsafeMutablePointer<CChar>? {
    autoreleasepool {
        do {
            let engine = Unmanaged<Engine>.fromOpaque(handle).takeUnretainedValue()
            let audio = UnsafeBufferPointer(start: samples, count: count)
            let result = try engine.transcribe(audio, mode: .verbatim, language: String(cString: language))
            if let error = result.alignmentError { throw EngineError.badModel(error) }
            guard result.text.isEmpty || !result.words.isEmpty else {
                throw EngineError.badModel("missing word timestamps")
            }
            let words = TimedWords(words: result.words, weakAlignment: result.weakAlignment)
            let encoded = try JSONEncoder().encode(words)
            return strdup(String(decoding: encoded, as: UTF8.self))
        } catch {
            failure.pointee = strdup(error.localizedDescription)
            return nil
        }
    }
}

@_cdecl("cap_nano_stream_transcribe")
public func capNanoStreamTranscribe(
    _ handle: UnsafeMutableRawPointer,
    _ key: UInt64,
    _ samples: UnsafePointer<Float>,
    _ count: Int,
    _ language: UnsafePointer<CChar>,
    _ failure: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>
) -> UnsafeMutablePointer<CChar>? {
    autoreleasepool {
        do {
            let engine = Unmanaged<Engine>.fromOpaque(handle).takeUnretainedValue()
            let audio = UnsafeBufferPointer(start: samples, count: count)
            let result = try engine.transcribeStreaming(key: key, audio: audio, language: String(cString: language))
            let response = StreamResponse(words: result.words, weakAlignment: result.weakAlignment, metrics: result.metrics)
            let encoded = try JSONEncoder().encode(response)
            return strdup(String(decoding: encoded, as: UTF8.self))
        } catch is StreamFallback {
            failure.pointee = strdup(capNanoStreamFallbackMarker)
            return nil
        } catch {
            failure.pointee = strdup(error.localizedDescription)
            return nil
        }
    }
}

@_cdecl("cap_nano_stream_reset")
public func capNanoStreamReset(_ handle: UnsafeMutableRawPointer) {
    autoreleasepool {
        let engine = Unmanaged<Engine>.fromOpaque(handle).takeUnretainedValue()
        engine.resetStreams()
    }
}

@_cdecl("cap_nano_release")
public func capNanoRelease(_ handle: UnsafeMutableRawPointer) {
    autoreleasepool { Unmanaged<Engine>.fromOpaque(handle).release() }
}

@_cdecl("cap_nano_free")
public func capNanoFree(_ text: UnsafeMutablePointer<CChar>) {
    free(text)
}
