// The Rust core (crates/ffi) through its generated bindings: it starts, answers commands as
// JSON, and keeps its secrets with the app.

import Foundation
import PatinaFFI
import Testing

final class TestHost: CoreHost, @unchecked Sendable {
    private let lock = NSLock()
    private var secrets: [String: String] = [:]
    private(set) var events: [(String, String)] = []

    func event(name: String, payload: String) {
        lock.withLock { events.append((name, payload)) }
    }

    func secret(key: String) -> String? {
        lock.withLock { secrets[key] }
    }

    func setSecret(key: String, value: String?) throws {
        lock.withLock { secrets[key] = value }
    }

    func engineOpen(id: UInt64) {}
    func engineSend(id: UInt64, line: String) {}
}

@Test func coreAnswersCommandsAsJson() async throws {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("patina-ffi-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    let paths = CorePaths(
        config: dir.appendingPathComponent("config").path, data: dir.appendingPathComponent("data").path,
        cache: dir.appendingPathComponent("cache").path, downloads: dir.appendingPathComponent("downloads").path)
    let device = DeviceInfo(platform: "iOS", platformVersion: "18.0", device: "iPhone", deviceName: "Test")
    let core = try Core(paths: paths, device: device, host: TestHost())
    let settings = try await core.call(method: "settings", args: "{}")
    let json = try JSONSerialization.jsonObject(with: Data(settings.utf8)) as? [String: Any]
    #expect(json != nil)
    let snapshot = try JSONSerialization.jsonObject(with: Data(core.snapshot().utf8)) as? [String: Any]
    #expect(snapshot != nil)
    await #expect(throws: CoreError.self) { try await core.call(method: "no_such_command", args: "{}") }
}
