// Live TV and DVR: the guide, tuning a channel and recordings (crates/core/src/livetv.rs).

import Foundation
import PlexKit

public enum LiveTv {
    public nonisolated struct Program: Sendable, Equatable, Codable {
        public var title: String
        /// Episode title or year.
        public var subtitle: String?
        public var guid: String?
        public var summary: String?
        public var thumb: String?
        public var beginsAt: Int
        public var endsAt: Int
    }

    public nonisolated struct Channel: Sendable, Equatable, Codable {
        public var dvr: String
        public var id: String
        public var number: String?
        public var title: String
        public var thumb: String?
        public var programs: [Program]
    }

    public nonisolated struct Recording: Sendable, Equatable, Codable {
        public var id: String
        public var title: String
        public var subtitle: String?
        public var beginsAt: Int?
        public var channel: String?
        public var status: String?
    }

    public nonisolated struct Rule: Sendable, Equatable, Codable {
        public var id: String
        public var title: String
        public var kind: String?
    }

    public nonisolated struct Recordings: Sendable, Equatable, Codable {
        public var upcoming: [Recording]
        public var rules: [Rule]
    }
}
