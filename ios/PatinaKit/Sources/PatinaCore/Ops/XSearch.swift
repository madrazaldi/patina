// Search across servers: one title with every copy the account's servers have
// (crates/core/src/ops/xsearch.rs). The core streams `Results` as servers answer.

import Foundation
import PlexKit

extension Ops {
    public enum XSearch {
        /// One file of a copy: what a person compares when choosing where to watch.
        public nonisolated struct Version: Sendable, Equatable, Codable {
            /// "1080p · H264 · MKV · 6.2 Mbps · 2.1 GB".
            public var label: String
            public var resolution: String?
            public var videoCodec: String?
            public var container: String?
            /// Kilobits per second.
            public var bitrate: Int?
            /// Bytes.
            public var size: Int?
            public var hdr: String?
        }

        /// A title as one server has it.
        public nonisolated struct ServerCopy: Sendable, Equatable, Codable {
            public var serverId: String
            public var serverName: String
            /// On the server this session is connected to.
            public var current: Bool
            public var library: String?
            /// The item, tagged with its server unless it is the current one.
            public var item: Metadata
            public var versions: [Version]
        }

        /// One title and every server that has it.
        public nonisolated struct Group: Sendable, Equatable, Codable {
            public var key: String
            public var title: String
            public var year: Int?
            public var kind: String
            /// The show and episode number for an episode, the artist for an album, ...
            public var subtitle: String?
            public var copies: [ServerCopy]
        }

        public nonisolated enum ServerState: String, Sendable, Equatable, Codable {
            case pending, done, failed, timedOut, offline
        }

        public nonisolated struct ServerStatus: Sendable, Equatable, Codable {
            public var id: String
            public var name: String
            public var current: Bool
            public var state: ServerState
            /// Titles this server contributed.
            public var count: Int
            public var error: String?
        }

        /// Everything found so far.
        public nonisolated struct Results: Sendable, Equatable, Codable {
            public var query: String
            public var groups: [Group] = []
            public var servers: [ServerStatus]
            /// Every server has answered, failed or timed out.
            public var done = false
        }
    }
}
