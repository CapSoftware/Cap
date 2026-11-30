// aggs.swift <count>: public aggregate input devices "CZ Agg n" wrapping BlackHole 2ch, so the
// computer lists more inputs (each one is another Core Audio question for the lid-closed lookup).
import CoreAudio
import Foundation

func prop<T>(_ id: AudioObjectID, _ sel: AudioObjectPropertySelector, _ value: inout T) -> OSStatus {
    var addr = AudioObjectPropertyAddress(mSelector: sel, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var size = UInt32(MemoryLayout<T>.size)
    return AudioObjectGetPropertyData(id, &addr, 0, nil, &size, &value)
}

var addr = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDevices, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
var size: UInt32 = 0
AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size)
var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &ids)
var base: String?
for id in ids {
    var name: CFString = "" as CFString
    var uid: CFString = "" as CFString
    _ = prop(id, kAudioObjectPropertyName, &name)
    _ = prop(id, kAudioDevicePropertyDeviceUID, &uid)
    if (name as String) == "BlackHole 2ch" { base = uid as String }
}
guard let base else { print("no BlackHole 2ch"); exit(1) }
let count = Int(CommandLine.arguments.dropFirst().first ?? "3") ?? 3
for i in 1...count {
    let desc: [String: Any] = [
        kAudioAggregateDeviceNameKey: "CZ Agg \(i)",
        kAudioAggregateDeviceUIDKey: "cz-agg-\(i)",
        kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: base]],
        kAudioAggregateDeviceIsPrivateKey: 0,
    ]
    var id = AudioObjectID(0)
    let status = AudioHardwareCreateAggregateDevice(desc as CFDictionary, &id)
    print("CZ Agg \(i): status \(status) id \(id)")
}
RunLoop.current.run(until: Date().addingTimeInterval(2))
