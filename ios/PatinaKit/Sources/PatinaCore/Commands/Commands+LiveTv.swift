// The "Live TV" commands.

import Foundation
import PlexKit

extension Commands {
    /// Whether the server has a DVR set up.
    public static func livetvAvailable(_ app: AppState) async throws -> Bool {
        try await app.call("livetv_available")
    }

    /// Channels with what is on for the next `hours` (1 to 24).
    public static func livetvGuide(_ app: AppState, hours: Int) async throws -> [LiveTv.Channel] {
        try await app.call("livetv_guide", ["hours": min(24, max(1, hours))])
    }

    /// Tune a channel and play it; `title` names it if the tuner doesn't.
    public static func livetvWatch(_ app: AppState, dvr: String, channel: String, title: String) async throws {
        try await app.run("livetv_watch", ["dvr": dvr, "channel": channel, "title": title])
    }

    public static func recordings(_ app: AppState) async throws -> LiveTv.Recordings {
        try await app.call("recordings")
    }

    /// Record a guide item with the server's default rule for it.
    public static func record(_ app: AppState, guid: String) async throws {
        try await app.run("record", ["guid": guid])
    }

    public static func deleteRecordingRule(_ app: AppState, id: String) async throws {
        try await app.run("delete_recording_rule", ["id": id])
    }
}
