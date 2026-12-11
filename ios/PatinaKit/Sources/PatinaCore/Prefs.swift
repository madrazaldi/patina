// Automatic playback preferences: which audio and subtitle tracks and which version of a
// title to use, remembered per profile and per show (crates/core/src/prefs). A show's rules
// override the profile's, field by field; a field a show leaves unset inherits the profile's.

import Foundation
import PlexKit

public enum Prefs {
    // MARK: Rules

    /// When subtitles are turned on. `keep` leaves the subtitle track as Plex has it;
    /// `foreign` is only for dialogue you can't follow: forced subtitles while the audio is in
    /// one of your languages, full subtitles when it is not.
    public nonisolated enum SubtitleMode: String, Codable, Sendable, CaseIterable {
        case keep, off, always, foreign
    }

    /// Which kind of subtitle track is wanted: `auto` full subtitles (forced ones when there
    /// are no others), `prefer` forced first then full, `avoid` never a forced track, `only`
    /// only forced tracks.
    public nonisolated enum ForcedMode: String, Codable, Sendable, CaseIterable {
        case auto, prefer, avoid, only
    }

    public nonisolated enum Resolution: String, Codable, Sendable, CaseIterable {
        case any, uhd = "4k", fhd = "1080", hd = "720", sd

        /// 1 (SD) to 4 (4K); `nil` for "any".
        var rank: Int? {
            switch self {
            case .any: nil
            case .uhd: 4
            case .fhd: 3
            case .hd: 2
            case .sd: 1
            }
        }

        public var label: String {
            switch self {
            case .any: "Any"
            case .uhd: "4K"
            case .fhd: "1080p"
            case .hd: "720p"
            case .sd: "SD"
            }
        }
    }

    public nonisolated enum HdrMode: String, Codable, Sendable, CaseIterable {
        case any, prefer, avoid
    }

    /// What a profile or show asks for. Every field is optional: `nil` means "not set" (a show
    /// then inherits the profile's value). Encoded with explicit nulls, as the Rust core wrote
    /// it; decoded leniently (`#[serde(default)]`): missing or invalid fields are unset.
    public nonisolated struct Rules: Codable, Sendable, Equatable {
        /// Languages in order of preference, as ISO codes or names ("eng", "ja", "French").
        public var audioLanguages: [String]?
        /// Subtitle languages; the audio languages when empty.
        public var subtitleLanguages: [String]?
        public var subtitles: SubtitleMode?
        public var forced: ForcedMode?
        /// Skip commentary and audio-description tracks.
        public var avoidCommentary: Bool?
        public var resolution: Resolution?
        /// Preferred video codec ("hevc", "h264", "av1", ...); empty for any.
        public var codec: String?
        public var hdr: HdrMode?

        public init(
            audioLanguages: [String]? = nil, subtitleLanguages: [String]? = nil, subtitles: SubtitleMode? = nil,
            forced: ForcedMode? = nil, avoidCommentary: Bool? = nil, resolution: Resolution? = nil,
            codec: String? = nil, hdr: HdrMode? = nil
        ) {
            self.audioLanguages = audioLanguages
            self.subtitleLanguages = subtitleLanguages
            self.subtitles = subtitles
            self.forced = forced
            self.avoidCommentary = avoidCommentary
            self.resolution = resolution
            self.codec = codec
            self.hdr = hdr
        }

        enum CodingKeys: String, CodingKey {
            case audioLanguages, subtitleLanguages, subtitles, forced, avoidCommentary, resolution, codec, hdr
        }

        public init(from decoder: any Decoder) throws {
            guard let c = try? decoder.container(keyedBy: CodingKeys.self) else {
                self.init()
                return
            }
            func strings(_ k: CodingKeys) -> [String]? {
                (try? c.decodeIfPresent([JSONValue].self, forKey: k))?.compactMap(\.stringValue)
            }
            func one<T: RawRepresentable>(_ k: CodingKeys) -> T? where T.RawValue == String {
                (try? c.decodeIfPresent(String.self, forKey: k)).flatMap { $0.flatMap(T.init(rawValue:)) }
            }
            self.init(
                audioLanguages: strings(.audioLanguages), subtitleLanguages: strings(.subtitleLanguages),
                subtitles: one(.subtitles), forced: one(.forced),
                avoidCommentary: (try? c.decodeIfPresent(Bool.self, forKey: .avoidCommentary)) ?? nil,
                resolution: one(.resolution), codec: (try? c.decodeIfPresent(String.self, forKey: .codec)) ?? nil,
                hdr: one(.hdr))
        }

        public func encode(to encoder: any Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(audioLanguages, forKey: .audioLanguages)
            try c.encode(subtitleLanguages, forKey: .subtitleLanguages)
            try c.encode(subtitles, forKey: .subtitles)
            try c.encode(forced, forKey: .forced)
            try c.encode(avoidCommentary, forKey: .avoidCommentary)
            try c.encode(resolution, forKey: .resolution)
            try c.encode(codec, forKey: .codec)
            try c.encode(hdr, forKey: .hdr)
        }

        /// `Rules.from(v)`: what the UI sends (absent fields) or what was stored.
        public static func from(_ v: JSONValue) -> Rules {
            guard let data = try? JSONEncoder().encode(v), let r = try? JSONDecoder().decode(Rules.self, from: data)
            else { return Rules() }
            return r
        }

        public var isEmpty: Bool {
            self == Rules()
        }

        /// These rules, with `base` filling every field this leaves unset.
        public func over(_ base: Rules) -> Rules {
            Rules(
                audioLanguages: audioLanguages ?? base.audioLanguages,
                subtitleLanguages: subtitleLanguages ?? base.subtitleLanguages, subtitles: subtitles ?? base.subtitles,
                forced: forced ?? base.forced, avoidCommentary: avoidCommentary ?? base.avoidCommentary,
                resolution: resolution ?? base.resolution, codec: codec ?? base.codec, hdr: hdr ?? base.hdr)
        }
    }

    /// Everything a front end shows about one profile or show.
    public nonisolated struct View: Sendable, Equatable, Codable {
        /// The profile's own rules.
        public var profile: Rules
        /// The show's own rules, when a show was asked for.
        public var show: Rules?
        /// What applies: the show's rules over the profile's.
        public var effective: Rules
    }

    /// A show with rules of its own.
    public nonisolated struct ShowRules: Sendable, Equatable, Codable {
        public var ratingKey: String
        public var title: String
        public var rules: Rules
    }
}
