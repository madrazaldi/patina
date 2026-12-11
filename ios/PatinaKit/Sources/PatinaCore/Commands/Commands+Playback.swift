// The "Playback" and "Bulk audio & subtitles" commands. The core plays through the app's
// engine (Player.swift); `select_track` is an iOS addition: the screen draws the track menus
// that mpv drew on the desktop.

import Foundation
import PlexKit

extension Commands {
    public static func play(_ app: AppState, request: Player.PlayRequest) {
        now(app, "play", ["request": request])
    }

    public static func control(_ app: AppState, command: Player.Control) {
        now(app, "control", ["command": command])
    }

    /// Volume, speed, chapters, repeat and the sleep timer.
    public static func tune(_ app: AppState, command: Controls.Tune) {
        now(app, "tune", ["command": command])
    }

    /// The playing item's controls and diagnostics; also pushed as `CoreEvent.playbackState`.
    public static func playbackState(_ app: AppState) -> PlaybackState? {
        (try? app.callNow("playback_state", as: PlaybackState?.self))?.map(app.withEngineDiagnostics)
    }

    /// The playback failure waiting for a decision; also pushed as `CoreEvent.playbackFailure`.
    public static func playbackFailure(_ app: AppState) -> PlaybackFailure? {
        (try? app.callNow("playback_failure", as: PlaybackFailure?.self)) ?? nil
    }

    public static func recoverPlayback(_ app: AppState, action: Failure.Recover) throws {
        try app.runNow("recover_playback", ["action": action])
    }

    public static func dismissFailure(_ app: AppState) {
        now(app, "dismiss_failure")
    }

    /// The queue saved by the last playback, to offer a Resume.
    public static func savedQueue(_ app: AppState) -> SavedQueueView? {
        (try? app.callNow("saved_queue", as: SavedQueueView?.self)) ?? nil
    }

    public static func resumeSaved(_ app: AppState) throws {
        try app.runNow("resume_saved")
    }

    public static func forgetSaved(_ app: AppState) {
        now(app, "forget_saved")
    }

    public static func queue(_ app: AppState, command: Player.QueueCommand) {
        now(app, "queue", ["command": command])
    }

    public static func queueItems(_ app: AppState, items: [Metadata]) throws {
        try app.runNow("queue_items", ["items": items])
    }

    public static func lyrics(_ app: AppState, ratingKey: String) async throws -> Lyrics.Lyrics? {
        try await app.call("lyrics", ["ratingKey": ratingKey])
    }

    /// Skip the intro or credits the screen offers (`NowPlaying.marker`).
    public static func skipMarker(_ app: AppState) {
        now(app, "skip_marker")
    }

    /// Switch the audio or subtitle track in the player; the choice is saved to Plex when the
    /// player settings sync streams.
    public static func selectTrack(_ app: AppState, choice: Player.TrackChoice) {
        Player.selectTrack(app, choice)
    }

    // MARK: Bulk audio & subtitles

    public static func tracksLoad(_ app: AppState, show: String) async throws {
        try await app.run("tracks_load", ["show": show])
    }

    public static func tracksView(_ app: AppState, query: Tracks.Query) throws -> Tracks.View {
        try app.callNow("tracks_view", ["query": query])
    }

    /// Save the planned changes, reporting `(done, total)` as they land.
    public static func tracksApply(
        _ app: AppState, changes: [Tracks.PartChange], progress: @escaping (Int, Int) -> Void
    ) async throws {
        let id = app.watch { v in
            if let done = v[0]?.intValue, let total = v[1]?.intValue { progress(done, total) }
        }
        defer { app.unwatch(id) }
        try await app.run("tracks_apply", ["changes": changes, "progressId": id])
    }

    /// Run a quick command now, in order with the others; a failure shows as an error toast.
    static func now(_ app: AppState, _ method: String, _ args: Args = Args()) {
        do {
            try app.runNow(method, args)
        } catch {
            app.error(error)
        }
    }
}
