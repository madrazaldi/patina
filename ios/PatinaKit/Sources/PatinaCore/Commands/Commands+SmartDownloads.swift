// Smart downloads: policies that keep the next episodes downloaded. Policies are scoped by
// account and server inside the core.

import Foundation
import PlexKit

extension Commands {
    public static func smartDownloads(_ app: AppState) -> Smart.Overview {
        Smart.overview(app)
    }

    /// Keep the next `keep` unwatched items of a show, season or playlist downloaded.
    public static func setSmartDownload(_ app: AppState, ratingKey: String, keep: Int, deleteWatched: Bool) async throws
        -> Smart.Policy
    {
        try await app.call(
            "set_smart_download", ["ratingKey": ratingKey, "keep": keep, "deleteWatched": deleteWatched])
    }

    public static func updateSmartDownload(_ app: AppState, id: String, patch: Smart.Patch) throws {
        try app.runNow("update_smart_download", ["id": id, "patch": patch])
    }

    public static func removeSmartDownload(_ app: AppState, id: String, deleteDownloads: Bool) throws {
        try app.runNow("remove_smart_download", ["id": id, "deleteDownloads": deleteDownloads])
    }

    /// Limit all downloads together to this many bytes; `nil` removes the limit.
    public static func setDownloadBudget(_ app: AppState, bytes: Int? = nil) throws {
        try app.runNow("set_download_budget", ["bytes": bytes])
    }

    /// Bring downloads in line with the policies now.
    @discardableResult
    public static func runSmartDownloads(_ app: AppState) async throws -> Smart.Report {
        try await app.call("run_smart_downloads")
    }
}
