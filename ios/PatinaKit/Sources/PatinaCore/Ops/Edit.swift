// Editing items: the tag changes `edit_metadata` takes (crates/core/src/ops/edit.rs).

import Foundation
import PlexKit

extension Ops {
    public enum Edit {
        public nonisolated struct TagEdit: Sendable, Equatable, Codable {
            /// `genre`, `label`, `collection`, `mood`, ...
            public var tag: String
            public var add: [String]
            public var remove: [String]

            public init(tag: String, add: [String], remove: [String]) {
                self.tag = tag
                self.add = add
                self.remove = remove
            }
        }
    }
}
