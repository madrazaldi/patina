// Playback preferences: the rules for picking versions and tracks, kept by the core.

import Foundation
import PlexKit

extension Commands {
    /// The profile's rules, and a show's when `show` is given, with what applies.
    public static func playbackPrefs(_ app: AppState, show: String? = nil) throws -> Prefs.View {
        try app.callNow("playback_prefs", ["show": show])
    }

    /// Replace the rules of the profile (`show: nil`), or of a show; empty rules clear them.
    public static func setPlaybackPrefs(_ app: AppState, show: String? = nil, title: String? = nil, rules: Prefs.Rules)
        throws
    {
        try app.runNow("set_playback_prefs", ["show": show, "title": title, "rules": rules])
    }

    /// Shows that have rules of their own.
    public static func playbackPrefsShows(_ app: AppState) throws -> [Prefs.ShowRules] {
        try app.callNow("playback_prefs_shows")
    }

    /// Index of the version of an item the rules prefer.
    public static func preferredVersion(_ app: AppState, item: Metadata) -> Int {
        (try? app.callNow("preferred_version", ["item": item])) ?? 0
    }

    /// Remember the track dialog's choices as the show's rules.
    public static func tracksRemember(_ app: AppState, query: Tracks.Query) throws {
        try app.runNow("tracks_remember", ["query": query])
    }
}
