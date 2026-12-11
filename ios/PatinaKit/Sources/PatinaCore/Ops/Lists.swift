// Watchlist, playlists and history (crates/core/src/ops/lists.rs).

import Foundation
import PlexKit

extension Ops {
    public enum Lists {
        public nonisolated struct PlaylistView: Sendable, Equatable, Codable {
            public var playlist: Metadata
            public var items: [Metadata]
            /// How many entries the server says the playlist has; more than `items.count` only
            /// when the safety limit cut loading short.
            public var total: Int
        }

        public nonisolated struct HistoryPage: Sendable, Equatable, Decodable {
            public var items: [Metadata]
            public var hasMore: Bool
            /// Account names by id (owners only).
            public var accounts: [Int: String]

            private enum Keys: String, CodingKey { case items, hasMore, accounts }

            public init(from decoder: any Decoder) throws {
                let c = try decoder.container(keyedBy: Keys.self)
                items = try c.decode([Metadata].self, forKey: .items)
                hasMore = try c.decode(Bool.self, forKey: .hasMore)
                // JSON object keys are strings; Swift would want an array for Int keys.
                let names = try c.decodeIfPresent([String: String].self, forKey: .accounts) ?? [:]
                accounts = Dictionary(names.compactMap { k, v in Int(k).map { ($0, v) } }, uniquingKeysWith: { a, _ in a })
            }
        }
    }
}
