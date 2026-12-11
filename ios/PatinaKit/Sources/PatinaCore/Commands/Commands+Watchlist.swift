// The "Watchlist" and "Playlists" commands.

import Foundation
import PlexKit

extension Commands {
    // MARK: Watchlist

    /// The plex.tv watchlist, up to 1000 items.
    public static func watchlist(_ app: AppState) async throws -> [Metadata] {
        try await app.call("watchlist")
    }

    public static func watchlisted(_ app: AppState, discoverId: String) async throws -> Bool {
        try await app.call("watchlisted", ["discoverId": discoverId])
    }

    public static func setWatchlisted(_ app: AppState, discoverId: String, on: Bool) async throws {
        try await app.run("set_watchlisted", ["discoverId": discoverId, "on": on])
    }

    // MARK: Playlists

    /// All playlists, or the non-smart ones of one kind (`video`, `audio`, `photo`).
    public static func playlists(_ app: AppState, kind: String? = nil) async throws -> [Metadata] {
        try await app.call("playlists", ["kind": kind])
    }

    /// A playlist and its entries; `nil` when it is gone.
    public static func playlist(_ app: AppState, id: String) async throws -> Ops.Lists.PlaylistView? {
        try await app.call("playlist", ["id": id])
    }

    /// Add an item to an existing playlist, or to a new one called `title`.
    public static func addToPlaylist(
        _ app: AppState, ratingKey: String, playlist: String? = nil, title: String? = nil, kind: String = "video"
    ) async throws {
        try await app.run(
            "add_to_playlist", ["ratingKey": ratingKey, "playlist": playlist, "title": title, "kind": kind])
    }

    /// Remove an entry (`itemId` is its `playlistItemID`); announces itself with a toast that offers Undo.
    public static func removeFromPlaylist(_ app: AppState, id: String, itemId: Int) async throws {
        try await app.run("remove_from_playlist", ["id": id, "itemId": itemId])
    }

    public static func deletePlaylist(_ app: AppState, id: String) async throws {
        try await app.run("delete_playlist", ["id": id])
    }

    /// Move an entry after another (`after` is a `playlistItemID`), or to the top.
    public static func movePlaylistItem(_ app: AppState, id: String, itemId: Int, after: Int? = nil) async throws {
        try await app.run("move_playlist_item", ["id": id, "itemId": itemId, "after": after])
    }

    public static func updatePlaylist(_ app: AppState, id: String, title: String, summary: String) async throws {
        try await app.run(
            "update_playlist",
            [
                "id": id, "title": title.trimmingCharacters(in: .whitespacesAndNewlines),
                "summary": summary.trimmingCharacters(in: .whitespacesAndNewlines),
            ])
    }

    public static func clearPlaylist(_ app: AppState, id: String) async throws {
        try await app.run("clear_playlist", ["id": id])
    }
}
