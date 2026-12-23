import Foundation

func rejects<T>(_ operation: () throws -> T) {
	do {
		_ = try operation()
		fatalError("Expected refusal")
	} catch {}
}

@main
struct RecordingLinkTests {
	static func main() throws {
		let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
		try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
		defer { try? FileManager.default.removeItem(at: root) }
		let project = root.appendingPathComponent("fixture.cap")
		let lock = root.appendingPathComponent("fixture.lock")
		try FileManager.default.createDirectory(at: project, withIntermediateDirectories: false)
		try Data().write(to: lock)
		let logFile = root.appendingPathComponent("cap-gpui.log.2026-12-10")
		let event = " INFO cap_gpui::session: recording started dir=" + project.path + "\n"
		let queued = " INFO cap_gpui::deeplink: queueing deep link action\n"
		try Data(event.utf8).write(to: logFile)
		let log = try StartLog(FileIdentity(logFile.path, type: S_IFREG))
		let library = Library(roots: [root.path])
		let lockDir = root.appendingPathComponent(".recording-locks")
		try FileManager.default.createDirectory(at: lockDir, withIntermediateDirectories: false)
		let marker = lockDir.appendingPathComponent("fixture.lock")
		try Data().write(to: marker)
		let snapshot = "p10\0\nn/ignore\0\nn" + logFile.path + "\0\n"
		let lockField = "n" + marker.path + "\0\n"
		let idle = try library.recordingFiles(snapshot)
		let active = try library.recordingFiles(snapshot + lockField)
		precondition(idle.lock == nil && active.lock?.path == marker.path)
		rejects { try library.recordingFiles(lockField) }
		rejects { try library.recordingFiles(snapshot + snapshot) }
		rejects { try library.recordingFiles(snapshot + lockField + lockField) }
		let staleStart = try log.started(project.path, acquiring: true)
		precondition(!staleStart)
		let handle = try FileHandle(forWritingTo: logFile)
		defer { try? handle.close() }
		try handle.seekToEnd()
		try handle.write(contentsOf: Data((queued + event).utf8))
		let current = try log.started(project.path, acquiring: true)
		precondition(current)
		rejects { try log.started("wrong.cap", acquiring: true) }
		try handle.write(contentsOf: Data(queued.utf8))
		rejects { try log.started(project.path, acquiring: true) }
		let stopping = try log.started(project.path, acquiring: false)
		precondition(stopping)
		try handle.write(contentsOf: Data(event.utf8))
		rejects { try log.started(project.path, acquiring: false) }

		let app = AppIdentity(pid: 10, launched: Date(), executable: "/fixture", bundle: nil)
		let original = try FileIdentity(project.path, type: S_IFDIR)
		let held = try FileIdentity(lock.path, type: S_IFREG)
		func recording(_ owner: AppIdentity, _ folder: FileIdentity, _ file: FileIdentity,
			_ inventory: Data = Data()) -> Recording {
			Recording(app: owner, project: folder, lock: file, mode: "studio", video: nil, inventory: inventory, log: log)
		}
		let owned = recording(app, original, held)
		let decoded = try JSONDecoder().decode(Recording.self, from: JSONEncoder().encode(owned))
		try requireOwnership(owned, observed: decoded)
		let replaced = AppIdentity(pid: app.pid, launched: app.launched.addingTimeInterval(1),
			executable: app.executable, bundle: app.bundle)
		try FileManager.default.moveItem(at: project, to: root.appendingPathComponent("old.cap"))
		try FileManager.default.createDirectory(at: project, withIntermediateDirectories: false)
		try Data().write(to: lock, options: .atomic)
		let newFolder = try FileIdentity(project.path, type: S_IFDIR)
		let newLock = try FileIdentity(lock.path, type: S_IFREG)
		let stale: [Recording?] = [nil, recording(replaced, original, held),
			recording(app, newFolder, held), recording(app, original, newLock),
			recording(app, original, held, Data([1]))]

		func attempt(_ dialogs: [Int?], _ states: [Recording?], wait: Double = 1) -> [String] {
			var remaining = dialogs
			var snapshots = states
			var events = [String]()
			do {
				try confirmAction(wait: wait, inspect: { remaining.removeFirst() },
					validate: { try requireOwnership(owned, observed: snapshots.removeFirst()) },
					send: { events.append("sent") }, press: { _ in events.append("pressed") })
			} catch {
				events.append("refused")
			}
			return events
		}
		precondition(attempt([nil], [owned], wait: 0) == ["sent", "refused"])
		precondition(attempt([1], []) == ["refused"])
		precondition(attempt([nil, 1, 2], [owned, owned]) == ["sent", "refused"])
		precondition(attempt([nil, 1, nil], [owned, owned]) == ["sent", "refused"])
		for state in stale {
			precondition(attempt([nil], [state]) == ["refused"])
			precondition(attempt([nil, 1], [owned, state]) == ["sent", "refused"])
		}
		precondition(attempt([nil, 1, 1], [owned, owned]) == ["sent", "pressed"])

		let unchanged = try newProject(["old"], since: ["old"])
		let fresh = try newProject(["old", "new"], since: ["old"])
		precondition(unchanged == nil && fresh == "new")
		rejects { try newProject(["one", "two"], since: []) }
		rejects { try newProject(["other"], since: ["old"]) }

		let studio = Data(#"{"status":{"status":"InProgress"}}"#.utf8)
		let instant = Data(#"{"recording":true,"upload":{"video_id":"video"}}"#.utf8)
		let studioID = try activeMetadata(studio, mode: "studio")
		let instantID = try activeMetadata(instant, mode: "instant")
		precondition(studioID == nil && instantID == "video")
		rejects { try activeMetadata(instant, mode: "studio") }
		rejects { try activeMetadata(studio, mode: "instant") }
		rejects { try activeMetadata(Data(#"{"recording":false}"#.utf8), mode: "instant") }
		rejects { try activeMetadata(Data(#"{"status":{"status":"Complete"}}"#.utf8), mode: "studio") }
		rejects { try activeMetadata(Data(), mode: "studio") }
		for action in ["start", "stop"] {
			let prompts = try Prompt.load("apps/desktop-gpui/locales", action: action, mode: "studio", target: "Display")
			precondition(!prompts.isEmpty)
			if action == "start" {
				precondition(prompts.allSatisfy { $0.message.contains("Display") })
			}
		}
		print("Recording ownership and confirmation tests passed")
	}
}
