// The "Browsing" commands: hubs, library sections, search and items.

import Foundation
import PlexKit

extension Commands {
    public static func homeHubs(_ app: AppState, layout: HomeLayout = .init()) async throws -> [Hub] {
        try await app.call("home_hubs", ["unified": layout.unified, "discovery": layout.discovery])
    }

    public static func sectionHubs(_ app: AppState, id: String) async throws -> [Hub] {
        try await app.call("section_hubs", ["id": id])
    }

    public static func sectionSorts(_ app: AppState, id: String) async throws -> [Directory] {
        try await app.call("section_sorts", ["id": id])
    }

    public static func sectionFilterValues(_ app: AppState, id: String, filter: String, kind: Int? = nil) async throws
        -> [Directory]
    {
        try await app.call("section_filter_values", ["id": id, "filter": filter, "kind": kind])
    }

    /// One page of a library section; `filters` are `(key, value)` pairs such as `("genre", "12")`.
    public static func sectionItems(
        _ app: AppState, id: String, kind: Int? = nil, sort: String? = nil, unwatched: Bool = false,
        filters: [(String, String)] = [], start: Int, size: Int
    ) async throws -> MediaContainer {
        try await app.call(
            "section_items",
            [
                "id": id, "kind": kind, "sort": sort, "unwatched": unwatched, "filters": pairs(filters),
                "start": start, "size": size,
            ])
    }

    public static func collections(_ app: AppState, id: String) async throws -> [Metadata] {
        try await app.call("collections", ["id": id])
    }

    /// Any server listing by key: "See all" for hubs, tag filters (genre, actor, ...).
    public static func listing(_ app: AppState, path: String, start: Int, size: Int) async throws -> MediaContainer {
        try await app.call("listing", ["path": path, "start": start, "size": size])
    }

    public static func search(_ app: AppState, query: String) async throws -> [Hub] {
        try await app.call("search", ["query": query])
    }

    /// `server` is the machine id of another server of the account (see `search_all_servers`).
    public static func metadata(_ app: AppState, server: String? = nil, ratingKey: String) async throws -> Metadata? {
        try await app.call("metadata", ["ratingKey": ratingKey, "server": server])
    }

    /// Seasons, episodes, albums, tracks or collection items of an item.
    public static func children(_ app: AppState, server: String? = nil, ratingKey: String, collection: Bool = false)
        async throws -> [Metadata]
    {
        try await app.call("children", ["ratingKey": ratingKey, "server": server, "collection": collection])
    }

    /// Rating key of the local copy of a plex.tv item, if the server has one.
    public static func findByGuid(_ app: AppState, guid: String) async throws -> String? {
        try await app.call("find_by_guid", ["guid": guid])
    }

    /// `(key, value)` pairs as the core reads them: two-element arrays.
    static func pairs(_ list: [(String, String)]) -> [[String]] {
        list.map { [$0.0, $0.1] }
    }
}
