// The "Item actions" commands: watched state, ratings, streams, metadata and artwork.

import Foundation
import PlexKit

extension Commands {
    /// Which artwork `artwork` and `setArtwork` mean.
    public enum ArtworkKind: String, Sendable {
        case poster, art
    }

    /// Mark an item (or a whole show, season or album) watched or unwatched; announces itself
    /// with a toast that offers Undo.
    public static func setWatched(_ app: AppState, server: String? = nil, ratingKey: String, watched: Bool) async throws {
        try await app.run("set_watched", ["ratingKey": ratingKey, "server": server, "watched": watched])
    }

    public static func setWatchedMany(_ app: AppState, ratingKeys: [String], watched: Bool) async throws {
        try await app.run("set_watched_many", ["ratingKeys": ratingKeys, "watched": watched])
    }

    public static func rate(_ app: AppState, ratingKey: String, rating: Double?) async throws {
        try await app.run("rate", ["ratingKey": ratingKey, "rating": rating])
    }

    /// Choose the audio and/or subtitle stream of a part (0 turns subtitles off).
    public static func selectStreams(
        _ app: AppState, server: String? = nil, partId: Int, audio: Int? = nil, subtitle: Int? = nil
    ) async throws {
        try await app.run(
            "select_streams", ["server": server, "partId": partId, "audio": audio, "subtitle": subtitle])
    }

    public static func refreshMetadata(_ app: AppState, ratingKey: String) async throws {
        try await app.run("refresh_metadata", ["ratingKey": ratingKey])
    }

    public static func analyzeMetadata(_ app: AppState, ratingKey: String) async throws {
        try await app.run("analyze_metadata", ["ratingKey": ratingKey])
    }

    public static func removeFromContinueWatching(_ app: AppState, ratingKey: String) async throws {
        try await app.run("remove_from_continue_watching", ["ratingKey": ratingKey])
    }

    /// Forget the resume position without changing the watched state.
    public static func clearProgress(_ app: AppState, ratingKey: String) async throws {
        try await app.run("clear_progress", ["ratingKey": ratingKey])
    }

    public static func deleteItem(_ app: AppState, ratingKey: String) async throws {
        try await app.run("delete_item", ["ratingKey": ratingKey])
    }

    /// Edit fields (locking them so refreshes keep the change) and tags.
    public static func editMetadata(
        _ app: AppState, ratingKey: String, fields: [(String, String)], tags: [Ops.Edit.TagEdit]
    ) async throws {
        try await app.run("edit_metadata", ["ratingKey": ratingKey, "fields": pairs(fields), "tags": tags])
    }

    /// Poster or background choices.
    public static func artwork(_ app: AppState, ratingKey: String, kind: ArtworkKind) async throws -> [Metadata] {
        try await app.call("artwork", ["ratingKey": ratingKey, "kind": kind.rawValue])
    }

    public static func setArtwork(_ app: AppState, ratingKey: String, kind: ArtworkKind, url: String) async throws {
        try await app.run("set_artwork", ["ratingKey": ratingKey, "kind": kind.rawValue, "url": url])
    }

    public static func matches(_ app: AppState, ratingKey: String, title: String? = nil, year: Int? = nil) async throws
        -> [MatchResult]
    {
        try await app.call("matches", ["ratingKey": ratingKey, "title": title, "year": year])
    }

    public static func applyMatch(_ app: AppState, ratingKey: String, guid: String, name: String? = nil) async throws {
        try await app.run("apply_match", ["ratingKey": ratingKey, "guid": guid, "name": name])
    }

    public static func unmatch(_ app: AppState, ratingKey: String) async throws {
        try await app.run("unmatch", ["ratingKey": ratingKey])
    }

    public static func searchSubtitles(
        _ app: AppState, ratingKey: String, language: String, hearingImpaired: Bool = false, forced: Bool = false
    ) async throws -> [MediaStream] {
        try await app.call(
            "search_subtitles",
            ["ratingKey": ratingKey, "language": language, "hearingImpaired": hearingImpaired, "forced": forced])
    }

    public static func downloadSubtitle(_ app: AppState, ratingKey: String, key: String) async throws {
        try await app.run("download_subtitle", ["ratingKey": ratingKey, "key": key])
    }

    public static func deleteStream(_ app: AppState, id: Int) async throws {
        try await app.run("delete_stream", ["id": id])
    }
}
