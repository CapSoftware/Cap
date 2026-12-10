import AppKit
import CoreGraphics
import Darwin
import Foundation

func fail(_ message: String) -> Never {
	FileHandle.standardError.write(Data("\(message)\n".utf8))
	exit(1)
}

@main
struct ActionSender {
	static func main() {
		do {
			if CommandLine.arguments.count == 4, CommandLine.arguments[2] == "--recording" {
				let request = try JSONDecoder().decode(LinkRequest.self, from: Data(CommandLine.arguments[3].utf8))
				try recordingLink(target: CommandLine.arguments[1], request: request, send: send)
				return
			}
			rawAction()
		} catch {
			fail(String(describing: error))
		}
	}
}

func rawAction() {
	guard CommandLine.arguments.count == 3 else {
		fail("usage: instant-mode-action-macos <pid> <url>")
	}

	guard let pid = pid_t(CommandLine.arguments[1]), kill(pid, 0) == 0 else {
		fail("target process is not running")
	}

	if CommandLine.arguments[2] == "--windows" {
		let rawWindows = CGWindowListCopyWindowInfo(
			[.optionAll, .excludeDesktopElements],
			kCGNullWindowID
		) as? [[String: Any]] ?? []
		let windows = rawWindows.compactMap { window -> [String: Any]? in
			guard
				let ownerPid = window[kCGWindowOwnerPID as String] as? NSNumber,
				ownerPid.int32Value == pid
			else {
				return nil
			}

			let bounds = window[kCGWindowBounds as String] as? [String: Any] ?? [:]
			return [
				"alpha": window[kCGWindowAlpha as String] as? NSNumber ?? 0,
				"bounds": bounds,
				"layer": window[kCGWindowLayer as String] as? NSNumber ?? 0,
				"name": window[kCGWindowName as String] as? String ?? "",
				"number": window[kCGWindowNumber as String] as? NSNumber ?? 0,
				"on_screen": window[kCGWindowIsOnscreen as String] as? NSNumber ?? false,
				"owner_name": window[kCGWindowOwnerName as String] as? String ?? "",
			]
		}
		let output: [String: Any] = [
			"pid": Int(pid),
			"windows": windows,
		]
		guard
			let data = try? JSONSerialization.data(
				withJSONObject: output,
				options: [.sortedKeys]
			)
		else {
			fail("failed to serialize window state")
		}
		FileHandle.standardOutput.write(data)
		FileHandle.standardOutput.write(Data("\n".utf8))
		exit(0)
	}

	let url = CommandLine.arguments[2]
	guard let query = URLComponents(string: url)?.queryItems, query.count == 1,
		query[0].name == "value", let value = query[0].value,
		let payload = try? JSONSerialization.jsonObject(with: Data(value.utf8)) as? [String: Any],
		payload.count == 1, let name = payload.keys.first,
		["open_camera", "set_camera_preview_state"].contains(name) else {
		fail("Only preview commands can bypass the recording checks")
	}
	send(pid, url)
}

func send(_ pid: pid_t, _ url: String) {
	let target = NSAppleEventDescriptor(processIdentifier: pid)
	let event = NSAppleEventDescriptor(
		eventClass: AEEventClass(kInternetEventClass),
		eventID: AEEventID(kAEGetURL),
		targetDescriptor: target,
		returnID: AEReturnID(kAutoGenerateReturnID),
		transactionID: AETransactionID(kAnyTransactionID)
	)
	event.setParam(
		NSAppleEventDescriptor(string: url),
		forKeyword: AEKeyword(keyDirectObject)
	)

	let status = AESendMessage(
		event.aeDesc,
		nil,
		AESendMode(kAENoReply),
		Int(kAEDefaultTimeout)
	)
	guard status == noErr else {
		fail("AESendMessage failed with status \(status)")
	}
}
