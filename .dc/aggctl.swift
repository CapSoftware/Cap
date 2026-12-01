// aggctl <log>: reads commands on stdin and changes the computer's audio inputs while a note
// records. Each line: `add <agg name> <sub device name>` (a public aggregate input wrapping that
// device, like plugging one in), `del <agg name>` (unplugging it), `default <device name>` (the
// system default input). Every action is logged as "<epoch_ms> <what> <status>".
import CoreAudio
import Foundation

let log = FileHandle(forWritingAtPath: CommandLine.arguments[1]) ?? {
    FileManager.default.createFile(atPath: CommandLine.arguments[1], contents: nil)
    return FileHandle(forWritingAtPath: CommandLine.arguments[1])!
}()
log.seekToEndOfFile()

func say(_ s: String) {
    let ms = Int(Date().timeIntervalSince1970 * 1000)
    log.write("\(ms) \(s)\n".data(using: .utf8)!)
}

func addr(_ sel: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(mSelector: sel, mScope: kAudioObjectPropertyScopeGlobal,
                               mElement: kAudioObjectPropertyElementMain)
}

func devices() -> [(AudioObjectID, String, String)] {
    var a = addr(kAudioHardwarePropertyDevices)
    var size: UInt32 = 0
    AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &a, 0, nil, &size)
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &a, 0, nil, &size, &ids)
    return ids.map { id in
        var n = addr(kAudioObjectPropertyName)
        var u = addr(kAudioDevicePropertyDeviceUID)
        var name: CFString = "" as CFString
        var uid: CFString = "" as CFString
        var s1 = UInt32(MemoryLayout<CFString>.size)
        var s2 = UInt32(MemoryLayout<CFString>.size)
        AudioObjectGetPropertyData(id, &n, 0, nil, &s1, &name)
        AudioObjectGetPropertyData(id, &u, 0, nil, &s2, &uid)
        return (id, name as String, uid as String)
    }
}

var made: [String: AudioObjectID] = [:]

func add(_ name: String, _ sub: String) {
    guard let base = devices().first(where: { $0.1 == sub }) else { say("add \(name) nosub"); return }
    let desc: [String: Any] = [
        kAudioAggregateDeviceNameKey: name,
        kAudioAggregateDeviceUIDKey: "dc-" + name.replacingOccurrences(of: " ", with: "-"),
        kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: base.2]],
        kAudioAggregateDeviceIsPrivateKey: 0,
    ]
    var id = AudioObjectID(0)
    let status = AudioHardwareCreateAggregateDevice(desc as CFDictionary, &id)
    if status == noErr { made[name] = id }
    say("add \(name) \(status)")
}

func del(_ name: String) {
    let id = made[name] ?? devices().first(where: { $0.1 == name })?.0
    guard let id else { say("del \(name) missing"); return }
    let status = AudioHardwareDestroyAggregateDevice(id)
    made[name] = nil
    say("del \(name) \(status)")
}

func setDefault(_ name: String) {
    guard let dev = devices().first(where: { $0.1 == name }) else { say("default \(name) missing"); return }
    var a = addr(kAudioHardwarePropertyDefaultInputDevice)
    var id = dev.0
    let status = AudioObjectSetPropertyData(AudioObjectID(kAudioObjectSystemObject), &a, 0, nil,
                                            UInt32(MemoryLayout<AudioObjectID>.size), &id)
    say("default \(name) \(status)")
}

var hogged: [String: AudioObjectID] = [:]

func hog(_ name: String, _ take: Bool) {
    guard let dev = devices().first(where: { $0.1 == name }) else { say("hog \(name) missing"); return }
    var a = addr(kAudioDevicePropertyHogMode)
    var pid: pid_t = take ? getpid() : -1
    let status = AudioObjectSetPropertyData(dev.0, &a, 0, nil, UInt32(MemoryLayout<pid_t>.size), &pid)
    var now: pid_t = 0
    var size = UInt32(MemoryLayout<pid_t>.size)
    AudioObjectGetPropertyData(dev.0, &a, 0, nil, &size, &now)
    if take { hogged[name] = dev.0 } else { hogged[name] = nil }
    say("\(take ? "hog" : "unhog") \(name) \(status) owner=\(now) me=\(getpid())")
}

say("ready")
while let line = readLine() {
    let parts = line.split(separator: "\t").map(String.init)
    guard let op = parts.first else { continue }
    switch op {
    case "add" where parts.count == 3: add(parts[1], parts[2])
    case "del" where parts.count == 2: del(parts[1])
    case "default" where parts.count == 2: setDefault(parts[1])
    case "hog" where parts.count == 2: hog(parts[1], true)
    case "unhog" where parts.count == 2: hog(parts[1], false)
    case "quit": for (name, _) in hogged { hog(name, false) }; for (name, _) in made { del(name) }; exit(0)
    default: say("bad \(line)")
    }
}
for (name, _) in made { del(name) }
