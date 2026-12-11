// The "Undo" commands: the core keeps the undo history.

import Foundation

extension Commands {
    public nonisolated struct UndoLast: Sendable, Equatable, Decodable {
        public var id: Int
        public var label: String
    }

    /// What ⌘Z would undo, if anything.
    public static func undoLast(_ app: AppState) -> UndoLast? {
        (try? app.callNow("undo_last", as: UndoLast?.self)) ?? nil
    }

    /// Undo entry `id` (a toast's Undo button), or the most recent one. Returns what was undone.
    @discardableResult
    public static func undoAction(_ app: AppState, id: Int? = nil) async throws -> String {
        try await app.call("undo_action", ["id": id])
    }
}
