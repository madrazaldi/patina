// Player controls beyond transport (volume, speed, chapters, repeat, a sleep timer) and the
// live diagnostics shown beside them, as the core (crates/core/src/controls.rs) sends them in
// the `playback-state` event. Change them with `Commands.tune`.

import Foundation
import PlexKit

public nonisolated struct PlaybackState: Sendable, Equatable, Codable {
    /// Percent (0 to 130).
    public var volume: Double
    public var muted: Bool
    /// The rate in effect (the engine may play less than was asked).
    public var speed: Double
    public var `repeat`: Controls.Repeat
    public var sleep: Controls.SleepState?
    public var chapters: [Controls.ChapterView]
    /// Index into `chapters` of the playing chapter.
    public var chapter: Int?
    public var diagnostics: Controls.Diagnostics
    /// Playback waits before the next episode.
    public var pause: Controls.Pause?
    /// Something better to play, offered when this copy keeps stopping to buffer.
    public var advice: Controls.Advice?
}

public enum Controls {
    /// What happens when the queue or item ends.
    public nonisolated enum Repeat: String, Sendable, Equatable, Codable {
        case off, one, all
    }

    /// Off, then the whole queue, then the item, then off again.
    public nonisolated static func nextRepeat(_ r: Repeat) -> Repeat {
        switch r {
        case .off: .all
        case .all: .one
        case .one: .off
        }
    }

    public nonisolated static func repeatLabel(_ r: Repeat) -> String {
        switch r {
        case .off: "off"
        case .one: "repeat one"
        case .all: "repeat all"
        }
    }

    /// Sleep timer presets cycled through by `cycleSleep`, in minutes.
    public nonisolated static let SLEEP_PRESETS = [15, 30, 45, 60, 90]

    /// A change to the running player.
    public nonisolated enum Tune: Sendable, Equatable, Encodable {
        /// Volume in percent (0 to 100).
        case volume(Double)
        case volumeBy(Double)
        /// Mute, unmute, or toggle with `nil`.
        case mute(Bool?)
        /// Playback speed (0.25 to 4).
        case speed(Double)
        case speedBy(Double)
        case `repeat`(Repeat)
        case cycleRepeat
        /// Jump to a chapter by index.
        case chapter(Int)
        case chapterBy(Int)
        case sleepOff
        case sleepMinutes(Int)
        case sleepEndOfItem
        /// Off, then each of `SLEEP_PRESETS`, then the end of the item, then off.
        case cycleSleep
        /// Start the episodes of this show at the current speed from now on.
        case rememberSpeed
        /// End the intermission or the countdown to the next episode.
        case `continue`
        case acceptAdvice
        case dismissAdvice

        private enum Keys: String, CodingKey {
            case kind, value, delta, on, mode, index, minutes
        }

        /// The Rust shape: `{"kind": "volumeBy", "delta": 5}`.
        public func encode(to encoder: any Encoder) throws {
            var c = encoder.container(keyedBy: Keys.self)
            switch self {
            case .volume(let v):
                try c.encode("volume", forKey: .kind)
                try c.encode(v, forKey: .value)
            case .volumeBy(let d):
                try c.encode("volumeBy", forKey: .kind)
                try c.encode(d, forKey: .delta)
            case .mute(let on):
                try c.encode("mute", forKey: .kind)
                try c.encode(on, forKey: .on)
            case .speed(let v):
                try c.encode("speed", forKey: .kind)
                try c.encode(v, forKey: .value)
            case .speedBy(let d):
                try c.encode("speedBy", forKey: .kind)
                try c.encode(d, forKey: .delta)
            case .repeat(let mode):
                try c.encode("repeat", forKey: .kind)
                try c.encode(mode, forKey: .mode)
            case .cycleRepeat: try c.encode("cycleRepeat", forKey: .kind)
            case .chapter(let i):
                try c.encode("chapter", forKey: .kind)
                try c.encode(max(i, 0), forKey: .index)
            case .chapterBy(let d):
                try c.encode("chapterBy", forKey: .kind)
                try c.encode(d, forKey: .delta)
            case .sleepOff: try c.encode("sleepOff", forKey: .kind)
            case .sleepMinutes(let m):
                try c.encode("sleepMinutes", forKey: .kind)
                try c.encode(max(m, 0), forKey: .minutes)
            case .sleepEndOfItem: try c.encode("sleepEndOfItem", forKey: .kind)
            case .cycleSleep: try c.encode("cycleSleep", forKey: .kind)
            case .rememberSpeed: try c.encode("rememberSpeed", forKey: .kind)
            case .continue: try c.encode("continue", forKey: .kind)
            case .acceptAdvice: try c.encode("acceptAdvice", forKey: .kind)
            case .dismissAdvice: try c.encode("dismissAdvice", forKey: .kind)
            }
        }
    }

    public nonisolated struct Pause: Sendable, Equatable, Codable {
        /// `upNext` (a countdown) or `intermission`.
        public var kind: String
        /// What plays next.
        public var title: String
        /// When it goes on by itself (ms since the epoch); `nil` waits for you.
        public var untilMs: Int?
    }

    public nonisolated struct Advice: Sendable, Equatable, Codable {
        public var title: String
        public var detail: String
    }

    public nonisolated struct ChapterView: Sendable, Equatable, Codable {
        public var title: String
        public var timeMs: Int
    }

    /// How the server is reached.
    public nonisolated struct ConnectionInfo: Sendable, Equatable, Codable {
        /// `local`, `remote`, `relay` or `offline` (a downloaded file).
        public var kind: String
        public var address: String?
    }

    public nonisolated static func offlineConnection() -> ConnectionInfo {
        ConnectionInfo(kind: "offline", address: nil)
    }

    public nonisolated struct Diagnostics: Sendable, Equatable, Codable {
        /// Playback is stalled waiting for data.
        public var buffering = false
        /// How full the buffer is while stalled, in percent (mpv only; `nil` on iOS).
        public var bufferPercent: Double?
        /// Seconds of media ahead of the playhead that are already buffered.
        public var bufferedSecs: Double?
        /// The decoder in use ("VideoToolbox", "dav1d", ...); `nil` is unknown.
        public var hwdec: String?
        /// Frames the video output dropped.
        public var droppedFrames = 0
        /// Frames the decoder dropped (mpv only; 0 on iOS).
        public var decoderDroppedFrames = 0
        public var connection: ConnectionInfo?
        /// Where playback restarted from a local checkpoint after the connection failed, if it did.
        public var recoveredFromMs: Int?
        /// "SDR", "HDR10", "Dolby Vision", ... (iOS).
        public var videoFormat: String?
        /// How the engine plays the item: "Direct (AVPlayer)", "Remux", "Software", ... (iOS).
        public var route: String?
        /// "1920×1080" (iOS).
        public var videoSize: String?
    }

    public nonisolated struct SleepState: Sendable, Equatable, Codable {
        /// `minutes` or `endOfItem`.
        public var mode: String
        /// When the timer ends, in milliseconds since the epoch (`minutes` only).
        public var endsAtMs: Int?
    }
}
