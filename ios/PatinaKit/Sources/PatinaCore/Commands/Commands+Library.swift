// The "Library browsing", "Pick something to watch", "Search across servers" and
// "Collections" commands, plus saved library views (kept in the core's settings).

import Foundation
import PlexKit

extension Commands {
    // MARK: Library browsing: filters, jump bar, folders, related

    /// Filters for a section and media type (genre, year, resolution, unwatched, ...).
    public static func sectionFilters(_ app: AppState, id: String, kind: Int? = nil) async throws -> [Ops.Library.FilterView] {
        try await app.call("section_filters", ["id": id, "kind": kind])
    }

    /// The jump bar: first characters of the titles, with how many start with each.
    public static func firstCharacters(_ app: AppState, id: String, kind: Int? = nil) async throws -> [Directory] {
        try await app.call("first_characters", ["id": id, "kind": kind])
    }

    /// A section's folder tree: the root, or the folder at `key`.
    public static func sectionFolders(_ app: AppState, id: String, key: String? = nil) async throws -> Ops.Library.FolderView {
        try await app.call("section_folders", ["id": id, "key": key])
    }

    /// Extra hubs for a detail page, plus sonically similar music. `server` is the machine id
    /// of another server of the account.
    public static func itemHubs(_ app: AppState, server: String? = nil, ratingKey: String, kind: String) async throws -> [Hub] {
        try await app.call("item_hubs", ["ratingKey": ratingKey, "kind": kind, "server": server])
    }

    // MARK: Saved views

    /// The saved views of a library on the connected server, in the order saved.
    public static func savedViews(_ app: AppState, library: String) -> [Ops.Views.SavedView] {
        (try? app.callNow("saved_views", ["library": library])) ?? []
    }

    /// A new view of `library` (not saved yet), in the connected account and server's scope.
    public static func newSavedView(_ app: AppState, library: String, name: String) throws -> Ops.Views.SavedView {
        try app.callNow("new_saved_view", ["library": library, "name": name])
    }

    /// Save a view; one of the same library and name is replaced.
    public static func saveView(_ app: AppState, view: Ops.Views.SavedView) throws {
        try app.runNow("save_view", ["view": view])
    }

    public static func deleteView(_ app: AppState, id: String) throws {
        try app.runNow("delete_view", ["id": id])
    }

    // MARK: Pick something to watch

    /// Libraries, genres and content ratings the form offers.
    public static func pickOptions(_ app: AppState) async throws -> Ops.Pick.Options {
        try await app.call("pick_options")
    }

    /// A few things to watch. Pass the rating keys offered so far in `query.exclude` to reroll.
    public static func pickSomething(_ app: AppState, query: Ops.Pick.Query = Ops.Pick.Query()) async throws -> Ops.Pick.Result {
        try await app.call("pick_something", ["query": query])
    }

    // MARK: Search across servers

    /// Search every server of the account; `progress` gets the results so far once at the
    /// start and after each server answers (on the main actor).
    @discardableResult
    public static func searchAllServers(
        _ app: AppState, query: String, progress: @escaping (Ops.XSearch.Results) -> Void = { _ in }
    ) async -> Ops.XSearch.Results {
        let id = app.watch { v in
            if let r = try? JSONDecoder().decode(Ops.XSearch.Results.self, from: Data(v.serialized().utf8)) {
                progress(r)
            }
        }
        defer { app.unwatch(id) }
        do {
            return try await app.call("search_all_servers", ["query": query, "progressId": id])
        } catch {
            app.error(error)
            return Ops.XSearch.Results(query: query, servers: [], done: true)
        }
    }

    // MARK: Collections

    /// Add an item to a collection, or to a new one called `title`.
    public static func addToCollection(_ app: AppState, ratingKey: String, collection: String? = nil, title: String? = nil)
        async throws
    {
        try await app.run("add_to_collection", ["ratingKey": ratingKey, "collection": collection, "title": title])
    }

    public static func removeFromCollection(_ app: AppState, id: String, ratingKey: String) async throws {
        try await app.run("remove_from_collection", ["id": id, "ratingKey": ratingKey])
    }

    /// Move an item after another (`after` is a rating key), or to the top.
    public static func moveCollectionItem(_ app: AppState, id: String, ratingKey: String, after: String? = nil) async throws {
        try await app.run("move_collection_item", ["id": id, "ratingKey": ratingKey, "after": after])
    }

    public static func deleteCollection(_ app: AppState, id: String) async throws {
        try await app.run("delete_collection", ["id": id])
    }

    /// Collection display settings: `mode` (-1..2) and/or `sort` (0..2).
    public static func collectionSettings(_ app: AppState, id: String, mode: Int? = nil, sort: Int? = nil) async throws {
        try await app.run("collection_settings", ["id": id, "mode": mode, "sort": sort])
    }
}
