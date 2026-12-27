// The bridge to the Rust core (crates/ffi through PatinaFFI) and the app's handle on it.
//
// The core is one per process (`Core::new` refuses a second). `AppState` makes it on first use
// and keeps it for the process's life; a later `AppState` (tests, previews) takes over its
// events. The core calls back on its own threads: events and engine commands are decoded there
// and handed to the main actor in the order they came; secrets are read from the store
// directly, since the core may wait on them.

import Foundation
import PatinaFFI
import PlexKit
import Synchronization

nonisolated private let log = logger("bridge")

/// What the core asks of the app, from any thread.
nonisolated final class CoreBridge: CoreHost, @unchecked Sendable {
    static let shared = CoreBridge()

    private let secrets = Mutex<(any SecretStore)?>(nil)

    func use(_ store: any SecretStore) {
        secrets.withLock { $0 = store }
    }

    func event(name: String, payload: String) {
        let data = Data(payload.utf8)
        if name == "progress" {
            guard let p = try? JSONDecoder().decode(ProgressPayload.self, from: data) else { return }
            DispatchQueue.main.async {
                MainActor.assumeIsolated { AppState.current?.progressed(p.id, p.value) }
            }
            return
        }
        let event: CoreEvent
        do {
            guard let decoded = try CoreEvent.decode(name: name, payload: data) else { return }
            event = decoded
        } catch {
            log.warn("could not read the core's \(name) event: \(error)")
            return
        }
        DispatchQueue.main.async {
            MainActor.assumeIsolated { AppState.current?.deliver(event) }
        }
    }

    func secret(key: String) -> String? {
        secrets.withLock { $0 }?.get(key)
    }

    func setSecret(key: String, value: String?) throws {
        guard let store = secrets.withLock({ $0 }) else { return }
        do {
            try store.set(key, value)
        } catch {
            throw PatinaFFI.CoreError.Failed(message: errorText(error))
        }
    }

    func engineOpen(id: UInt64) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated { AppState.current?.shim?.open(id) }
        }
    }

    func engineSend(id: UInt64, line: String) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated { AppState.current?.shim?.receive(id, line) }
        }
    }
}

nonisolated private struct ProgressPayload: Decodable {
    var id: UInt64
    var value: JSONValue
}

/// A command's arguments: a JSON object. `nil` values are left out.
public nonisolated struct Args: Encodable, Sendable, ExpressibleByDictionaryLiteral {
    public typealias Key = String
    public typealias Value = (any Encodable & Sendable)?

    fileprivate var pairs: [(String, any Encodable & Sendable)]

    public init(dictionaryLiteral elements: (Key, Value)...) {
        pairs = elements.compactMap { key, value in value.map { (key, $0) } }
    }

    public init() {
        pairs = []
    }

    /// Add an argument; `nil` leaves it out.
    public mutating func set(_ key: String, _ value: (any Encodable & Sendable)?) {
        pairs.removeAll { $0.0 == key }
        if let value { pairs.append((key, value)) }
    }

    private struct Name: CodingKey {
        var stringValue: String
        var intValue: Int? { nil }
        init(stringValue: String) { self.stringValue = stringValue }
        init?(intValue: Int) { nil }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: Name.self)
        for (key, value) in pairs {
            try c.encode(value, forKey: Name(stringValue: key))
        }
    }

    var json: String {
        get throws {
            String(decoding: try JSONEncoder().encode(self), as: UTF8.self)
        }
    }
}

/// A reply the caller doesn't read.
public nonisolated struct Ignored: Decodable, Sendable {
    public init(from decoder: any Decoder) throws {}
}

/// Shared application state: the core, and what the app hands it.
public final class AppState {
    /// The process's core; `nil` until the first `AppState`, or when it could not start.
    private static var core: PatinaFFI.Core?
    /// Why the core could not start.
    private static var coreError: String?
    /// The `AppState` the core's events go to (the newest).
    static weak var current: AppState?

    private let sink: any EventSink
    public let environment: AppEnvironment
    private var started = false
    private var tasks: [Int: Task<Void, Never>] = [:]
    private var nextTask = 0
    private var progress: [UInt64: (JSONValue) -> Void] = [:]
    private var nextProgress: UInt64 = 0
    /// Runs the core's player commands on the app's engine (see Player.swift).
    var shim: Player.Shim?
    /// The engine's own diagnostics, which the core's don't cover (format, route, size).
    var engineDiagnostics = EngineDiagnostics()
    private var lastPlaybackState: PlaybackState?

    /// Make the core (the first time) and send its events to `sink`. Nothing starts until
    /// `Session.restore`.
    public init(sink: any EventSink, environment: AppEnvironment) {
        self.sink = sink
        self.environment = environment
        AppState.current = self
        CoreBridge.shared.use(environment.secrets)
        guard AppState.core == nil, AppState.coreError == nil else { return }
        let paths = environment.paths
        for dir in [paths.config, paths.data, paths.cache, paths.downloads] {
            try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        }
        do {
            AppState.core = try PatinaFFI.Core(
                paths: CorePaths(
                    config: paths.config.path, data: paths.data.path, cache: paths.cache.path,
                    downloads: paths.downloads.path),
                device: DeviceInfo(
                    platform: environment.platform, platformVersion: environment.platformVersion,
                    device: environment.device, deviceName: environment.deviceName),
                host: CoreBridge.shared)
        } catch {
            let text = AppState.text(error)
            AppState.coreError = text
            log.error("the core could not start: \(text)")
        }
    }

    public var paths: Paths { environment.paths }

    /// Start the core's work: restore the session, resume downloads and sync.
    func start() {
        guard !started else { return }
        started = true
        if let core = AppState.core {
            core.start()
        } else {
            setStageFailed()
        }
    }

    private func setStageFailed() {
        emit(.stage(.failed(message: "Patina could not start: \(AppState.coreError ?? "unknown error")")))
    }

    /// Save what is pending and stop the core's background work (the app is terminating).
    func shutdown() {
        AppState.core?.shutdown()
    }

    public func emit(_ event: CoreEvent) {
        sink.emit(event)
    }

    /// An event from the core.
    fileprivate func deliver(_ event: CoreEvent) {
        if case .playbackState(let state) = event {
            lastPlaybackState = state
            emit(.playbackState(state.map(withEngineDiagnostics)))
            return
        }
        emit(event)
    }

    /// The core reads diagnostics from mpv's properties; the engine knows more.
    func withEngineDiagnostics(_ state: PlaybackState) -> PlaybackState {
        var state = state
        state.diagnostics.videoFormat = engineDiagnostics.videoFormat
        state.diagnostics.route = engineDiagnostics.route
        state.diagnostics.videoSize = engineDiagnostics.videoSize
        return state
    }

    /// The engine reported new diagnostics: show what only it knows straight away.
    func engineDiagnosticsChanged(_ d: EngineDiagnostics) {
        let changed = d.videoFormat != engineDiagnostics.videoFormat || d.route != engineDiagnostics.route
            || d.videoSize != engineDiagnostics.videoSize
        engineDiagnostics = d
        if changed, let state = lastPlaybackState { emit(.playbackState(withEngineDiagnostics(state))) }
    }

    fileprivate func progressed(_ id: UInt64, _ value: JSONValue) {
        progress[id]?(value)
    }

    /// Run a detached task: it is tracked, and its failure is logged instead of lost.
    /// Cancelling the returned task cancels the work.
    @discardableResult
    public func spawn<T: Sendable>(_ op: @escaping @MainActor () async throws -> T) -> Task<T?, Never> {
        let task = Task<T?, Never> {
            do {
                return try await op()
            } catch is CancellationError {
                return nil
            } catch {
                log.warn("background task failed: \(errorText(error))")
                return nil
            }
        }
        nextTask += 1
        let id = nextTask
        tasks[id] = Task { [weak self] in
            _ = await task.value
            self?.tasks[id] = nil
        }
        return task
    }

    /// Returns when every task spawned so far has finished (tests).
    public func settled() async {
        while let (_, task) = tasks.first {
            await task.value
        }
    }

    /// The settings as saved now.
    public func settings() -> Commands.AppSettings {
        Commands.settings(self)
    }

    public func toast(_ text: String) {
        emit(.toast(Toast(text: text, error: false)))
    }

    public func error(_ text: String) {
        emit(.toast(Toast(text: text, error: true)))
    }

    public func error(_ e: any Error) {
        error(errorText(e))
    }

    // MARK: Calls

    private func requireCore() throws -> PatinaFFI.Core {
        guard let core = AppState.core else {
            throw CoreError("Patina could not start: \(AppState.coreError ?? "unknown error")")
        }
        return core
    }

    private nonisolated static func text(_ error: any Error) -> String {
        if case .Failed(let message)? = error as? PatinaFFI.CoreError { return message }
        return errorText(error)
    }

    private nonisolated static func decode<T: Decodable>(_ method: String, _ reply: String) throws -> T {
        do {
            return try JSONDecoder().decode(T.self, from: Data(reply.utf8))
        } catch {
            log.error("could not read the reply to \(method): \(error)")
            throw CoreError("Unexpected reply from the core to \(method).")
        }
    }

    /// Run a command and decode its reply.
    func call<T: Decodable>(_ method: String, _ args: Args = Args(), as type: T.Type = T.self) async throws -> T {
        let core = try requireCore()
        let json = try args.json
        let reply: String
        do {
            reply = try await core.call(method: method, args: json)
        } catch {
            throw CoreError(AppState.text(error))
        }
        return try AppState.decode(method, reply)
    }

    /// Run a command whose reply the caller doesn't read.
    func run(_ method: String, _ args: Args = Args()) async throws {
        _ = try await call(method, args, as: Ignored.self)
    }

    /// Run a command on this thread, blocking until it returns: for the quick ones the
    /// screens read while drawing (state, settings, the downloads list).
    func callNow<T: Decodable>(_ method: String, _ args: Args = Args(), as type: T.Type = T.self) throws -> T {
        let core = try requireCore()
        let json = try args.json
        let reply: String
        do {
            reply = try core.callSync(method: method, args: json)
        } catch {
            throw CoreError(AppState.text(error))
        }
        return try AppState.decode(method, reply)
    }

    /// `callNow` for a command whose reply the caller doesn't read.
    func runNow(_ method: String, _ args: Args = Args()) throws {
        _ = try callNow(method, args, as: Ignored.self)
    }

    /// Run a command in the background, showing its failure as an error toast.
    func send(_ method: String, _ args: Args = Args()) {
        spawn { [weak self] in
            guard let self else { return }
            do {
                try await run(method, args)
            } catch {
                self.error(error)
            }
        }
    }

    /// A preview picture of what plays, when the server made some.
    func seekPreview(ms: Int) async -> Data? {
        await AppState.core?.seekPreview(ms: Int64(ms))
    }

    /// The core's snapshot, read directly (it never fails).
    func snapshotNow() -> Snapshot {
        guard let core = AppState.core else {
            var s = Snapshot.empty
            s.stage = .failed(message: "Patina could not start: \(AppState.coreError ?? "unknown error")")
            return s
        }
        return (try? AppState.decode("snapshot", core.snapshot())) ?? Snapshot.empty
    }

    /// A progress handler the core reaches through `progressId`; remove it with `unwatch`.
    func watch(_ handler: @escaping (JSONValue) -> Void) -> UInt64 {
        nextProgress += 1
        let id = nextProgress
        progress[id] = handler
        return id
    }

    func unwatch(_ id: UInt64) {
        progress[id] = nil
    }

    /// A Plex image, resized and cached by the core.
    func image(_ source: String, width: Int, height: Int, server: String?) async -> Data? {
        guard let core = AppState.core else { return nil }
        return await core.image(
            source: source, width: UInt32(clamping: max(width, 0)), height: UInt32(clamping: max(height, 0)),
            server: server)
    }

    /// The poster saved with a download.
    func downloadPoster(_ id: String) -> Data? {
        AppState.core?.downloadPoster(id: id)
    }

    /// An engine reply or event for the core's player.
    func engineReceive(_ id: UInt64, _ line: String) {
        AppState.core?.engineReceive(id: id, line: line)
    }

    /// The engine went away (the core's `quit`, or the app's player stopped).
    func engineClose(_ id: UInt64) {
        AppState.core?.engineClose(id: id)
    }
}
