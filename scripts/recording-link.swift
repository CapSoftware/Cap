import AppKit
import ApplicationServices
import CryptoKit
import Foundation

struct Refusal: Error, CustomStringConvertible {
	let description: String
	init(_ reason: String) { description = reason }
}

struct AppIdentity: Codable, Equatable {
	let pid: pid_t
	let launched: Date
	let executable: String
	let bundle: String?

	static func resolve(_ target: String) throws -> Self {
		let app: NSRunningApplication
		if let pid = pid_t(target) {
			guard pid > 0, let running = NSRunningApplication(processIdentifier: pid) else {
				throw Refusal("The target Cap process exited")
			}
			app = running
		} else {
			let matches = NSRunningApplication.runningApplications(withBundleIdentifier: target)
			guard matches.count == 1 else { throw Refusal("Expected one running Cap instance") }
			app = matches[0]
		}
		guard !app.isTerminated, let launched = app.launchDate, let executable = app.executableURL else {
			throw Refusal("Unable to identify Cap")
		}
		return Self(pid: app.processIdentifier, launched: launched,
			executable: executable.resolvingSymlinksInPath().path, bundle: app.bundleIdentifier)
	}
}

struct FileIdentity: Codable, Equatable {
	let path: String
	let device: Int32
	let inode: UInt64
	let created: Date

	init(_ path: String, type: mode_t) throws {
		var info = stat()
		guard lstat(path, &info) == 0, info.st_mode & S_IFMT == type else {
			throw Refusal("Missing or unexpected recording file")
		}
		self.path = path
		device = info.st_dev
		inode = info.st_ino
		created = Date(timeIntervalSince1970: Double(info.st_birthtimespec.tv_sec)
			+ Double(info.st_birthtimespec.tv_nsec) / 1e9)
	}
}

struct Recording: Codable, Equatable {
	let app: AppIdentity
	let project: FileIdentity
	let lock: FileIdentity
	let mode: String
	let video: String?
	let inventory: Data
	let log: StartLog
}

struct StartLog: Codable, Equatable {
	let file: FileIdentity
	let offset: UInt64

	init(_ file: FileIdentity) throws {
		self.file = file
		let handle = try FileHandle(forReadingFrom: URL(fileURLWithPath: file.path))
		defer { try? handle.close() }
		offset = try handle.seekToEnd()
	}

	func started(_ project: String, acquiring: Bool) throws -> Bool {
		guard try FileIdentity(file.path, type: S_IFREG) == file else {
			throw Refusal("Cap's session log was replaced")
		}
		let handle = try FileHandle(forReadingFrom: URL(fileURLWithPath: file.path))
		defer { try? handle.close() }
		try handle.seek(toOffset: offset)
		let bytes = try handle.read(upToCount: 8 * 1024 * 1024) ?? Data()
		guard bytes.count < 8 * 1024 * 1024, let text = String(data: bytes, encoding: .utf8) else {
			throw Refusal("Cannot verify session history")
		}
		let lines = text.split(separator: "\n", omittingEmptySubsequences: false).dropLast()
		let starts = lines.filter { $0.contains(" cap_gpui::session: recording started ") }
		let queued = lines.filter { $0.hasSuffix(" cap_gpui::deeplink: queueing deep link action") }
		guard !lines.contains(where: {
			$0.contains(" cap_gpui::session: recording failed to start")
				|| $0.contains(" cap_gpui::session: recording start task died")
				|| $0.contains(" cap_gpui::session: recording finished")
				|| $0.contains(" cap_gpui::session: Studio capture stopped;")
				|| $0.contains(" cap_gpui::session: recording pipeline failed")
				|| $0.contains(" cap_gpui::deeplink: failed to handle deep link action")
		}), starts.count <= 1, !acquiring || queued.count <= 1 else {
			throw Refusal("Conflicting recording activity")
		}
		guard let start = starts.first else { return false }
		guard start.hasSuffix(" cap_gpui::session: recording started dir=" + project),
			let request = queued.first, request.startIndex < start.startIndex else {
			throw Refusal("Start was not followed by this project's activation")
		}
		return true
	}
}

struct Library {
	let roots: [String]

	func projects() throws -> Set<String> {
		var paths = Set<String>()
		for root in roots {
			let files: [String]
			do {
				files = try FileManager.default.contentsOfDirectory(atPath: root)
			} catch CocoaError.fileReadNoSuchFile {
				continue
			}
			for name in files where name.hasSuffix(".cap") {
				paths.insert((root as NSString).appendingPathComponent(name))
			}
		}
		return paths
	}

	func openFiles(of app: AppIdentity) throws -> (lock: FileIdentity?, log: FileIdentity) {
		let task = Process()
		task.executableURL = URL(fileURLWithPath: "/usr/sbin/lsof")
		task.arguments = ["-nP", "-a", "-p", String(app.pid), "-F0pn"]
		let output = Pipe()
		task.standardOutput = output
		try task.run()
		let data = output.fileHandleForReading.readDataToEndOfFile()
		task.waitUntilExit()
		guard task.terminationStatus == 0, let text = String(data: data, encoding: .utf8),
			text.hasPrefix("p\(app.pid)\0") else { throw Refusal("Cannot read Cap's open files") }
		return try recordingFiles(text)
	}

	func recordingFiles(_ text: String) throws -> (lock: FileIdentity?, log: FileIdentity) {
		let paths = text.split(separator: "\0").compactMap { field -> String? in
			let value = field.drop(while: { $0 == "\n" })
			guard value.hasPrefix("n/") else { return nil }
			return String(value.dropFirst())
		}
		let locks = paths.filter { $0.contains("/.recording-locks/") }
		let logs = paths.filter {
			$0.contains("/cap-gpui.log.") &&
				$0.range(of: #"/cap-gpui\.log\.\d{4}-\d{2}-\d{2}$"#, options: .regularExpression) != nil
		}
		guard locks.count <= 1, logs.count == 1 else { throw Refusal("Ambiguous Cap recording locks or logs") }
		return try (locks.first.map { try FileIdentity($0, type: S_IFREG) }, FileIdentity(logs[0], type: S_IFREG))
	}

	func active(_ project: FileIdentity, app: AppIdentity, mode: String, paths: Set<String>,
		log: StartLog, acquiring: Bool) throws -> Recording? {
		let files = try openFiles(of: app)
		guard files.log == log.file else { throw Refusal("Cap's log changed") }
		guard try log.started(project.path, acquiring: acquiring) else { return nil }
		guard let lock = files.lock else { throw Refusal("Cap released the recording lock") }
		let parent = (project.path as NSString).deletingLastPathComponent
		guard (lock.path as NSString).deletingLastPathComponent == parent + "/.recording-locks" else {
			throw Refusal("Cap is recording in another library")
		}
		let meta = URL(fileURLWithPath: project.path).appendingPathComponent("recording-meta.json")
		_ = try FileIdentity(meta.path, type: S_IFREG)
		let video = try activeMetadata(Data(contentsOf: meta), mode: mode)
		let inventory = Data(SHA256.hash(data: Data(paths.sorted().joined(separator: "\0").utf8)))
		return Recording(app: app, project: project, lock: lock, mode: mode,
			video: video, inventory: inventory, log: log)
	}
}

func activeMetadata(_ data: Data, mode: String) throws -> String? {
	struct Metadata: Decodable {
		struct Status: Decodable { let status: String }
		struct Upload: Decodable { let video_id: String }
		let status: Status?
		let recording: Bool?
		let upload: Upload?
	}
	let meta = try JSONDecoder().decode(Metadata.self, from: data)
	if mode == "studio", meta.status?.status == "InProgress", meta.recording == nil { return nil }
	if mode == "instant", meta.recording == true, meta.status == nil,
		let id = meta.upload?.video_id, !id.isEmpty { return id }
	throw Refusal("Project is not an active \(mode) recording")
}

func newProject(_ paths: Set<String>, since before: Set<String>) throws -> String? {
	let added = paths.subtracting(before)
	guard paths.isSuperset(of: before), added.count <= 1 else {
		throw Refusal("Ambiguous changes in the recording library")
	}
	return added.first
}

func requireOwnership(_ expected: Recording, observed: Recording?) throws {
	guard observed == expected else { throw Refusal("Recording identity changed") }
}

func confirmAction<Button: Equatable>(
	wait: TimeInterval, inspect: () throws -> Button?, validate: () throws -> Void,
	send: () throws -> Void, press: (Button) throws -> Void
) throws {
	guard try inspect() == nil else { throw Refusal("Cap already has an open dialog") }
	try validate()
	try send()
	let deadline = ProcessInfo.processInfo.systemUptime + wait
	while ProcessInfo.processInfo.systemUptime < deadline {
		if let button = try inspect() {
			try validate()
			guard try inspect() == button else { throw Refusal("Confirmation changed") }
			try press(button)
			return
		}
		Thread.sleep(forTimeInterval: 0.2)
	}
	throw Refusal("No matching confirmation shown")
}

struct Confirmation: Equatable {
	let dialog: AXUIElement
	let button: AXUIElement

	static func == (lhs: Self, rhs: Self) -> Bool {
		CFEqual(lhs.dialog, rhs.dialog) && CFEqual(lhs.button, rhs.button)
	}

	func press() throws {
		guard AXUIElementPerformAction(button, kAXPressAction as CFString) == .success else {
			throw Refusal("Could not press the confirmation button")
		}
	}
}

struct Prompt {
	let title: String
	let message: String
	let accept: String
	let cancel: String

	static func load(_ directory: String, action: String, mode: String, target: String) throws -> [Self] {
		let names = try FileManager.default.contentsOfDirectory(atPath: directory)
		return try names.filter { $0.hasSuffix(".toml") }.compactMap { name in
			let text = try String(contentsOfFile: directory + "/" + name, encoding: .utf8)
			guard let section = text.components(separatedBy: "[main.link_\(action)]").dropFirst().first else {
				return nil
			}
			guard let common = text.components(separatedBy: "[common]").dropFirst().first else {
				throw Refusal("Missing common translations")
			}
			func value(_ key: String) throws -> String {
				let source = key == "cancel" ? common : section
				let lines = source.components(separatedBy: "\n[")[0].components(separatedBy: "\n")
				guard let line = lines.first(where: { $0.hasPrefix(key + " = ") }),
					let field = line.split(separator: "\"", maxSplits: 2).dropFirst().first else {
					throw Refusal("Missing recording prompt translation")
				}
				return String(field)
			}
			let message = try action == "stop" ? value("message")
				: value(mode).replacingOccurrences(of: "{target}", with: target)
			return try Self(title: value("title"), message: message, accept: value(action), cancel: value("cancel"))
		}
	}
}

func confirmation(_ pid: pid_t, prompts: [Prompt]) throws -> Confirmation? {
	func attribute<T>(_ element: AXUIElement, _ key: String) throws -> T {
		var owner: pid_t = 0
		var value: CFTypeRef?
		guard AXUIElementGetPid(element, &owner) == .success, owner == pid,
			AXUIElementCopyAttributeValue(element, key as CFString, &value) == .success,
			let result = value as? T else { throw Refusal("Cannot verify Cap's Accessibility elements") }
		return result
	}
	let windows: [AXUIElement] = try attribute(AXUIElementCreateApplication(pid), kAXWindowsAttribute)
	var dialogs = [AXUIElement]()
	for window in windows {
		let subrole: String = try attribute(window, kAXSubroleAttribute)
		let children: [AXUIElement] = try attribute(window, kAXChildrenAttribute)
		if subrole == kAXDialogSubrole || subrole == kAXSystemDialogSubrole { dialogs.append(window) }
		for child in children where try attribute(child, kAXRoleAttribute) as String == kAXSheetRole {
			dialogs.append(child)
		}
	}
	guard let dialog = dialogs.first else { return nil }
	guard dialogs.count == 1 else { throw Refusal("Multiple Cap dialogs") }
	let children: [AXUIElement] = try attribute(dialog, kAXChildrenAttribute)
	var text = [String]()
	var buttons = [(String, AXUIElement)]()
	for child in children {
		let role: String = try attribute(child, kAXRoleAttribute)
		if role == kAXStaticTextRole {
			text.append(try attribute(child, kAXValueAttribute))
		} else if role == kAXButtonRole {
			buttons.append((try attribute(child, kAXTitleAttribute), child))
		}
	}
	let matches = buttons.filter { title, _ in
		prompts.contains { prompt in
			title == prompt.accept && buttons.contains { $0.0 == prompt.cancel } && text.contains(prompt.title)
				&& text.contains { $0.components(separatedBy: "\n").contains(prompt.message) }
		}
	}
	guard buttons.count == 2, matches.count == 1,
		try attribute(matches[0].1, kAXEnabledAttribute) as Bool else {
		throw Refusal("Unexpected Cap dialog")
	}
	return Confirmation(dialog: dialog, button: matches[0].1)
}

struct LinkRequest: Decodable {
	let action: String
	let payload: String
	let roots: [String]
	let locales: String
	let wait: Double
	let executable: String?
	let appPath: String?
}

func recordingLink(target: String, request: LinkRequest, send: (pid_t, String) throws -> Void) throws {
	let app = try AppIdentity.resolve(target)
	let caller = getppid()
	func checkProcess() throws {
		guard caller > 1, getppid() == caller, try AppIdentity.resolve(target) == app else {
			throw Refusal("The verifier or Cap process changed")
		}
	}
	if let path = request.executable, URL(fileURLWithPath: path).resolvingSymlinksInPath().path != app.executable {
		throw Refusal("Wrong Cap executable")
	}
	if let path = request.appPath,
		!app.executable.hasPrefix(URL(fileURLWithPath: path).resolvingSymlinksInPath().path + "/Contents/MacOS/") {
		throw Refusal("Wrong Cap app bundle")
	}
	let library = Library(roots: request.roots.map { URL(fileURLWithPath: $0).resolvingSymlinksInPath().path })
	func dispatch(_ json: String) throws {
		guard let encoded = json.addingPercentEncoding(withAllowedCharacters: .alphanumerics) else {
			throw Refusal("Cannot encode recording link")
		}
		try checkProcess()
		try send(app.pid, "cap-desktop://action?value=" + encoded)
	}
	func confirm(_ json: String, mode: String, capture: String, validate: () throws -> Void) throws -> Date {
		let prompts = try Prompt.load(request.locales, action: request.action, mode: mode, target: capture)
		guard request.wait.isFinite, request.wait > 0, !prompts.isEmpty, AXIsProcessTrusted() else {
			throw Refusal("Recording verification needs prompt translations and Accessibility permission")
		}
		var pressed = Date()
		try confirmAction(wait: request.wait, inspect: {
			try checkProcess()
			return try confirmation(app.pid, prompts: prompts)
		}, validate: validate, send: { try dispatch(json) }, press: {
			pressed = Date()
			try $0.press()
		})
		return pressed
	}

	if request.action == "start" {
		guard let payload = try JSONSerialization.jsonObject(with: Data(request.payload.utf8)) as? [String: Any],
			payload.count == 1, let start = payload["start_recording"] as? [String: Any],
			let mode = start["mode"] as? String, ["studio", "instant"].contains(mode),
			let capture = start["capture_mode"] as? [String: Any],
			let name = (capture["screen"] ?? capture["window"] ?? (capture["area"] as? [String: Any])?["screen"]) as? String else {
			throw Refusal("Invalid Start request")
		}
		let before = try library.projects()
		let log = try StartLog(library.openFiles(of: app).log)
		let pressed = try confirm(request.payload, mode: mode, capture: name) {
			let files = try library.openFiles(of: app)
			guard files.log == log.file, files.lock == nil, try library.projects() == before else {
				throw Refusal("Cap is busy or the library changed before Start")
			}
		}
		let deadline = ProcessInfo.processInfo.systemUptime + 30
		var candidate: FileIdentity?
		while ProcessInfo.processInfo.systemUptime < deadline {
			try checkProcess()
			let paths = try library.projects()
			if let path = try newProject(paths, since: before) {
				let project = try FileIdentity(path, type: S_IFDIR)
				guard project.created >= pressed, candidate == nil || candidate == project else {
					throw Refusal("The new project predates Start or changed identity")
				}
				candidate = project
				if let owned = try library.active(project, app: app, mode: mode, paths: paths, log: log, acquiring: true) {
					guard owned.lock.created >= pressed else { throw Refusal("Recording lock predates Start") }
					let receipt = try JSONEncoder().encode(owned).base64EncodedString()
					let result = ["confirmation": "confirmed", "project": path, "receipt": receipt]
					print(String(decoding: try JSONEncoder().encode(result), as: UTF8.self))
					return
				}
			} else if candidate != nil {
				throw Refusal("New project disappeared")
			}
			Thread.sleep(forTimeInterval: 0.25)
		}
		throw Refusal("No new active recording after Start")
	}

	guard let data = Data(base64Encoded: request.payload) else { throw Refusal("Missing Start receipt") }
	let owned = try JSONDecoder().decode(Recording.self, from: data)
	func validate() throws {
		let paths = try library.projects()
		let project = try FileIdentity(owned.project.path, type: S_IFDIR)
		guard owned.app == app, owned.project == project, paths.contains(project.path) else {
			throw Refusal("Cap or the recording changed")
		}
		let current = try library.active(project, app: app, mode: owned.mode, paths: paths,
			log: owned.log, acquiring: false)
		try requireOwnership(owned, observed: current)
	}
	switch request.action {
	case "stop":
		_ = try confirm("\"stop_recording\"", mode: owned.mode, capture: "", validate: validate)
		print("confirmed")
	case "pause", "resume":
		try validate()
		try dispatch("\"\(request.action)_recording\"")
	default:
		throw Refusal("Unknown recording action")
	}
}
