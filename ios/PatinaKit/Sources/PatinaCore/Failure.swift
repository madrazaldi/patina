// A playback that failed and is waiting for a decision (crates/core/src/failure.rs), and the
// queue saved by the last playback (crates/core/src/recovery.rs).

import Foundation
import PlexKit

/// What went wrong and what can be done about it; pushed as `CoreEvent.playbackFailure`.
public nonisolated struct PlaybackFailure: Sendable, Equatable, Codable {
    /// Changes with every failure, so a front end can tell a new one from the same one.
    public var id: Int
    public var item: Metadata
    /// One line for the person: what went wrong.
    public var reason: String
    /// The underlying error, for the details disclosure.
    public var detail: String?
    public var kind: Failure.Kind
    public var phase: Failure.Phase
    /// Where playback was, so a retry resumes there.
    public var positionMs: Int
    /// The version (media) that failed.
    public var mediaIndex: Int
    /// The quality preset that failed.
    public var quality: String
    /// The next preset down, when a lower one could work.
    public var lowerQuality: Failure.QualityChoice?
    public var canRetry: Bool
    /// Items left in the queue after this one.
    public var remaining: Int
}

public enum Failure {
    public nonisolated enum Kind: String, Sendable, Equatable, Codable {
        /// The server could not be reached or stopped answering.
        case network
        /// The file could not be decoded.
        case format
        /// The audio or video output failed.
        case output
        case other
    }

    public nonisolated enum Phase: String, Sendable, Equatable, Codable {
        case start, playing
    }

    public nonisolated struct QualityChoice: Sendable, Equatable, Codable {
        public var id: String
        public var label: String
    }

    /// What to do about a failure.
    public nonisolated enum Recover: Sendable, Equatable, Encodable {
        /// Try the same thing again.
        case retry
        /// Play another version of the item.
        case version(Int)
        /// Play at the next quality down.
        case lowerQuality

        private enum Keys: String, CodingKey { case kind, index }

        /// The Rust shape: `{"kind": "version", "index": 1}`.
        public func encode(to encoder: any Encoder) throws {
            var c = encoder.container(keyedBy: Keys.self)
            switch self {
            case .retry: try c.encode("retry", forKey: .kind)
            case .version(let i):
                try c.encode("version", forKey: .kind)
                try c.encode(max(i, 0), forKey: .index)
            case .lowerQuality: try c.encode("lowerQuality", forKey: .kind)
            }
        }
    }
}

/// What a front end shows in its "Resume" offer.
public nonisolated struct SavedQueueView: Sendable, Equatable, Codable {
    public var current: Metadata
    public var positionMs: Int
    public var index: Int
    public var count: Int
    public var savedAt: Int
}
