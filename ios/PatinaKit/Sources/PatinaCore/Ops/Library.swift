// Library browsing beyond plain listings (crates/core/src/ops/library.rs).

import Foundation
import PlexKit

extension Ops {
    public enum Library {
        public nonisolated struct FilterView: Sendable, Equatable, Codable {
            public var filter: String
            public var title: String
            /// `string`, `integer`, `tag` or `boolean`.
            public var kind: String
        }

        public nonisolated struct FolderView: Sendable, Equatable, Codable {
            public var title: String?
            public var directories: [Directory]
            public var items: [Metadata]
        }
    }
}
