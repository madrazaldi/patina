// Playback reports: the core tells Plex where playback is, in order, retrying while the
// server is unreachable (crates/core/src/report.rs).

import Foundation

public enum Report {
    /// Wait up to `timeoutMs` for the playback reports to reach Plex. The app calls this when
    /// it moves to the background. Returns whether everything was delivered.
    @discardableResult
    public static func flush(_ timeoutMs: Int = 10_000) async -> Bool {
        guard let app = AppState.current else { return true }
        let args: Args = ["timeoutMs": max(timeoutMs, 0)]
        return (try? await app.call("flush_reports", args, as: Bool.self)) ?? false
    }
}
