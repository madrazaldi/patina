// The "Downloads" commands. The core keeps the list and moves the files; transfers run while
// the app is open.

import Foundation
import PlexKit

extension Commands {
    public static func downloads(_ app: AppState) -> [Download] {
        Downloads.list(app.paths)
    }

    /// Queue an item, or every playable item of a show, season, album or playlist. Returns how many were added.
    public static func download(
        _ app: AppState, server: String? = nil, ratingKey: String, options: DownloadOptions = DownloadOptions()
    ) async throws -> Int {
        try await app.call("download", ["server": server, "ratingKey": ratingKey, "options": options])
    }

    public static func removeDownload(_ app: AppState, id: String) {
        now(app, "remove_download", ["id": id])
    }

    public static func pauseDownload(_ app: AppState, id: String) {
        now(app, "pause_download", ["id": id])
    }

    public static func retryDownload(_ app: AppState, id: String) {
        now(app, "retry_download", ["id": id])
    }

    /// Play downloads offline, in the order given.
    public static func playDownloads(_ app: AppState, ids: [String]) throws {
        try app.runNow("play_downloads", ["ids": ids])
    }

    /// Show the downloads folder (`Documents/Downloads`, in the Files app).
    public static func openDownloadsFolder(_ app: AppState, _ host: any Host) async throws {
        let dir = app.paths.downloads
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try await host.openPath(dir.path)
    }
}
