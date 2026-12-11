// Track lyrics from Plex lyric streams (crates/core/src/lyrics.rs): LRC files become timed
// lines, plain text stays untimed.

import Foundation

public enum Lyrics {
    public nonisolated struct Line: Sendable, Equatable, Codable {
        public var timeMs: Int?
        public var text: String
    }

    public nonisolated struct Lyrics: Sendable, Equatable, Codable {
        public var synced: Bool
        public var lines: [Line]
    }
}
