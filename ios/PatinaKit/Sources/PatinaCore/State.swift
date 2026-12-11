// The state the front end mirrors, as the Rust core (crates/core/src/state.rs) sends it.
//
// The core runs in Rust (crates/ffi, through PatinaFFI): the session, the player, downloads,
// smart downloads, offline sync and the reports to the server all live there. This package
// keeps what the screens need: the types the core's JSON decodes into, `Commands` (one
// wrapper per core command), the bridge (Bridge.swift) and the player shim (Player.swift),
// which runs the core's mpv commands on the app's `PlaybackEngine`.
//
// Conventions:
//
// * Types decode the core's JSON with the default keys: the core sends camelCase (and Plex's
//   own names for PlexKit models). Where Swift and Rust differ in shape the type has its own
//   `init(from:)` or `encode(to:)`.
// * Everything runs on the main actor (the package's default isolation). The bridge decodes
//   events off the main thread and delivers them on it, in order.
// * `throw CoreError(text)` for errors people see; `errorText(e)` is the text of any error.

import Foundation
import PlexKit

/// An error with a message for people.
public nonisolated struct CoreError: Error, LocalizedError, Sendable, Equatable {
    public let message: String

    public init(_ message: String) {
        self.message = message
    }

    public var errorDescription: String? { message }
}

/// The text of a caught error.
public nonisolated func errorText(_ e: any Error) -> String {
    switch e {
    case let e as PlexError: e.message
    case let e as CoreError: e.message
    case is CancellationError: "cancelled"
    default: e.localizedDescription
    }
}

/// `anyhow::Context`: the outer message, then the cause ("outer: inner").
public nonisolated func context(_ e: any Error, _ message: String) -> CoreError {
    CoreError("\(message): \(errorText(e))")
}

/// Where the app is in the sign-in / connect flow.
public nonisolated enum Stage: Sendable, Equatable, Codable {
    case booting
    case login
    case pickServer(servers: [ServerView], user: UserView)
    case connecting(name: String)
    case ready
    case failed(message: String)

    /// The Rust `kind` tag.
    public var kind: String {
        switch self {
        case .booting: "booting"
        case .login: "login"
        case .pickServer: "pickServer"
        case .connecting: "connecting"
        case .ready: "ready"
        case .failed: "failed"
        }
    }

    private enum Keys: String, CodingKey {
        case kind, servers, user, name, message
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "booting": self = .booting
        case "login": self = .login
        case "pickServer":
            self = .pickServer(
                servers: try c.decode([ServerView].self, forKey: .servers), user: try c.decode(UserView.self, forKey: .user))
        case "connecting": self = .connecting(name: try c.decode(String.self, forKey: .name))
        case "ready": self = .ready
        case "failed": self = .failed(message: try c.decode(String.self, forKey: .message))
        case let other:
            throw DecodingError.dataCorruptedError(forKey: .kind, in: c, debugDescription: "unknown stage \(other)")
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        try c.encode(kind, forKey: .kind)
        switch self {
        case .pickServer(let servers, let user):
            try c.encode(servers, forKey: .servers)
            try c.encode(user, forKey: .user)
        case .connecting(let name): try c.encode(name, forKey: .name)
        case .failed(let message): try c.encode(message, forKey: .message)
        case .booting, .login, .ready: break
        }
    }
}

/// The functions of the session flow that the app calls outside `Commands`.
public enum Session {
    /// A PIN sign-in in progress.
    public nonisolated struct NewPin: Sendable, Equatable, Codable {
        public var id: Int
        public var code: String
        public var url: String
        public var attempt: Int

        public init(id: Int, code: String, url: String, attempt: Int) {
            self.id = id
            self.code = code
            self.url = url
            self.attempt = attempt
        }
    }

    /// Start the core: restore the saved session (or show the sign-in), resume what was
    /// interrupted and start the background work.
    public static func restore(_ app: AppState) async {
        app.start()
    }
}

/// A plex.tv account as front ends see it (no tokens).
public nonisolated struct UserView: Sendable, Equatable, Codable {
    public var uuid: String?
    public var name: String
    public var email: String?
    public var thumb: String?
    public var plexPass: Bool

    public init(uuid: String?, name: String, email: String?, thumb: String?, plexPass: Bool) {
        self.uuid = uuid
        self.name = name
        self.email = email
        self.thumb = thumb
        self.plexPass = plexPass
    }
}

/// A server resource as front ends see it (no tokens or connections).
public nonisolated struct ServerView: Sendable, Equatable, Codable {
    public var id: String
    public var name: String
    public var owned: Bool
    public var sourceTitle: String?
    public var platform: String?
    public var version: String?
    public var presence: Bool

    public init(
        id: String, name: String, owned: Bool, sourceTitle: String?, platform: String?, version: String?,
        presence: Bool
    ) {
        self.id = id
        self.name = name
        self.owned = owned
        self.sourceTitle = sourceTitle
        self.platform = platform
        self.version = version
        self.presence = presence
    }
}

public nonisolated struct SessionView: Sendable, Equatable, Codable {
    public var accountId: String
    public var serverName: String
    public var serverId: String
    public var machineIdentifier: String?
    public var baseUrl: String
    public var owned: Bool
    public var hasTv: Bool
    public var user: UserView?
    public var servers: [ServerView]
}

public nonisolated struct NowPlaying: Sendable, Equatable, Codable {
    public var item: Metadata
    public var positionMs: Int
    public var durationMs: Int
    public var paused: Bool
    public var transcoding: Bool
    public var queueLen: Int
    public var queuePos: Int
    /// Queue entry id of the item (see QueueView).
    public var uid: Int
    /// In the closing credits or last seconds with something queued after: show "Up next".
    public var ending: Bool
    /// Playback stops when this item ends.
    public var stopAfter: Bool
    public var live: Bool
    /// A downloaded file played offline.
    public var local: Bool
    /// The intro or credits in view, which the screen offers to skip (`Commands.skipMarker`).
    public var marker: SkipMarker?

    public init(
        item: Metadata, positionMs: Int, durationMs: Int, paused: Bool, transcoding: Bool, queueLen: Int,
        queuePos: Int, uid: Int, ending: Bool, stopAfter: Bool, live: Bool, local: Bool, marker: SkipMarker? = nil
    ) {
        self.item = item
        self.positionMs = positionMs
        self.durationMs = durationMs
        self.paused = paused
        self.transcoding = transcoding
        self.queueLen = queueLen
        self.queuePos = queuePos
        self.uid = uid
        self.ending = ending
        self.stopAfter = stopAfter
        self.live = live
        self.local = local
        self.marker = marker
    }
}

/// An intro or credits marker the player can skip.
public nonisolated struct SkipMarker: Sendable, Equatable, Codable {
    /// `intro` or `credits`.
    public var kind: String
    public var startMs: Int
    public var endMs: Int
    /// Skipping moves on to the next item (the final credits with something queued after, or
    /// "stop after this"), rather than seeking past the marker.
    public var skipsToNext: Bool

    public init(kind: String, startMs: Int, endMs: Int, skipsToNext: Bool) {
        self.kind = kind
        self.startMs = startMs
        self.endMs = endMs
        self.skipsToNext = skipsToNext
    }
}

public nonisolated struct QueueItem: Sendable, Equatable, Codable {
    public var uid: Int
    public var item: Metadata

    public init(uid: Int, item: Metadata) {
        self.uid = uid
        self.item = item
    }
}

/// The running play queue, in play order.
public nonisolated struct QueueView: Sendable, Equatable, Codable {
    public var items: [QueueItem]
    public var current: Int?
    public var shuffled: Bool
    public var stopAfter: Bool

    public init(items: [QueueItem], current: Int?, shuffled: Bool, stopAfter: Bool) {
        self.items = items
        self.current = current
        self.shuffled = shuffled
        self.stopAfter = stopAfter
    }
}

/// A background task on the server (scan, analysis, ...), from live notifications.
public nonisolated struct ServerActivity: Sendable, Equatable, Codable {
    public var uuid: String
    public var kind: String
    public var title: String
    public var subtitle: String?
    public var progress: Int
    public var cancellable: Bool
    public var sectionId: String?

    public init(
        uuid: String, kind: String, title: String, subtitle: String?, progress: Int, cancellable: Bool,
        sectionId: String?
    ) {
        self.uuid = uuid
        self.kind = kind
        self.title = title
        self.subtitle = subtitle
        self.progress = progress
        self.cancellable = cancellable
        self.sectionId = sectionId
    }
}

public nonisolated struct Toast: Sendable, Equatable, Codable {
    public var text: String
    public var error: Bool
    /// Id of an undo entry that reverses what the toast reports (`Commands.undoAction`).
    public var undo: Int?

    public init(text: String, error: Bool, undo: Int? = nil) {
        self.text = text
        self.error = error
        self.undo = undo
    }
}

/// Everything a front end needs to render its first frame.
public nonisolated struct Snapshot: Sendable, Equatable, Codable {
    public var connected: Bool
    public var stage: Stage
    public var session: SessionView?
    public var sections: [Directory]
    public var nowPlaying: NowPlaying?
    public var queue: QueueView?
    public var activities: [ServerActivity]
    public var revision: Int

    /// Before the core answers: booting, nothing else.
    public static let empty = Snapshot(
        connected: true, stage: .booting, session: nil, sections: [], nowPlaying: nil, queue: nil, activities: [],
        revision: 0)
}

/// What the next "revision" event covers, so views can refetch only what changed.
/// `all` means the change could not be narrowed down (watch state, unknown sections).
public nonisolated struct Changes: Sendable, Equatable, Codable {
    public var all = false
    /// Library section ids that changed.
    public var sections: [String] = []
    /// Rating keys that changed, when the server said which.
    public var items: [String] = []

    public init(all: Bool = false, sections: [String] = [], items: [String] = []) {
        self.all = all
        self.sections = sections
        self.items = items
    }

    public static func everything() -> Changes {
        Changes(all: true)
    }
}

/// A state change for the front end.
public nonisolated enum CoreEvent: Sendable, Equatable {
    case connection(online: Bool)
    case settingsChanged
    case stage(Stage)
    case session(SessionView?, sections: [Directory])
    case nowPlaying(NowPlaying?)
    case queue(QueueView?)
    case activities([ServerActivity])
    /// Watch state may have changed; views refetch.
    case revision(Int)
    /// What the revision that follows covers (sent just before it). A revision with no
    /// preceding `changes` may affect anything.
    case changes(Changes)
    case toast(Toast)
    case downloads([Download])
    /// Playback sessions on the server changed.
    case sessionsChanged
    /// Volume, speed, chapters, repeat, sleep timer and diagnostics of the playing item; `nil` when nothing plays.
    case playbackState(PlaybackState?)
    /// Playback failed and can be retried, changed or dismissed; `nil` clears it.
    case playbackFailure(PlaybackFailure?)
}

/// The event's name, as the core sends it (`CoreEvent::name`).
public nonisolated func eventName(_ e: CoreEvent) -> String {
    switch e {
    case .connection: "connection"
    case .settingsChanged: "settings-changed"
    case .stage: "stage"
    case .session: "session"
    case .nowPlaying: "now-playing"
    case .queue: "queue"
    case .activities: "activities"
    case .revision: "revision"
    case .changes: "library-changed"
    case .toast: "toast"
    case .downloads: "downloads"
    case .sessionsChanged: "sessions-changed"
    case .playbackState: "playback-state"
    case .playbackFailure: "playback-failure"
    }
}

nonisolated private struct SessionPayload: Decodable {
    var session: SessionView?
    var sections: [Directory]
}

extension CoreEvent {
    /// Decode an event the core sent; `nil` for a name this app does not know.
    public nonisolated static func decode(name: String, payload: Data) throws -> CoreEvent? {
        func get<T: Decodable>(_ type: T.Type) throws -> T {
            try JSONDecoder().decode(T.self, from: payload)
        }
        switch name {
        case "connection": return .connection(online: try get(Bool.self))
        case "settings-changed": return .settingsChanged
        case "stage": return .stage(try get(Stage.self))
        case "session":
            let p = try get(SessionPayload.self)
            return .session(p.session, sections: p.sections)
        case "now-playing": return .nowPlaying(try get(NowPlaying?.self))
        case "queue": return .queue(try get(QueueView?.self))
        case "activities": return .activities(try get([ServerActivity].self))
        case "revision": return .revision(try get(Int.self))
        case "library-changed": return .changes(try get(Changes.self))
        case "toast": return .toast(try get(Toast.self))
        case "downloads": return .downloads(try get([Download].self))
        case "sessions-changed": return .sessionsChanged
        case "playback-state": return .playbackState(try get(PlaybackState?.self))
        case "playback-failure": return .playbackFailure(try get(PlaybackFailure?.self))
        default: return nil
        }
    }
}

/// Receives every CoreEvent, on the main actor.
public protocol EventSink: AnyObject {
    func emit(_ event: CoreEvent)
}

/// A sink that drops every event (tests).
public final class NullSink: EventSink {
    public init() {}
    public func emit(_ event: CoreEvent) {}
}

/// A sink that calls a closure.
public final class CallbackSink: EventSink {
    private let f: (CoreEvent) -> Void

    public init(_ f: @escaping (CoreEvent) -> Void) {
        self.f = f
    }

    public func emit(_ event: CoreEvent) {
        f(event)
    }
}
