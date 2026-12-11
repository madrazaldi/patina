// Bulk audio and subtitles: one choice applied to every episode of a show or season
// (crates/core/src/tracks.rs).

import Foundation
import PlexKit

public enum Tracks {
    public nonisolated struct PartChange: Sendable, Equatable, Codable {
        public var partId: Int
        public var audio: Int?
        public var subtitle: Int?

        public init(partId: Int, audio: Int?, subtitle: Int?) {
            self.partId = partId
            self.audio = audio
            self.subtitle = subtitle
        }
    }

    /// What applying a choice would do across the episodes in scope.
    public nonisolated struct Plan: Sendable, Equatable, Codable {
        public var changes: [PartChange] = []
        /// Episodes (with changes) that would be touched.
        public var episodes = 0
        public var noAudio: [String] = []
        public var noSubtitle: [String] = []
    }

    public nonisolated struct Query: Sendable, Equatable, Codable {
        public var show: String
        /// Season index; `nil` means every season.
        public var season: Int?
        /// Episode whose tracks are offered; defaults to the first in scope.
        public var reference: String?
        public var audio: Int?
        /// "keep", "off" or a stream id.
        public var subtitle: String

        public init(show: String, season: Int? = nil, reference: String? = nil, audio: Int? = nil, subtitle: String) {
            self.show = show
            self.season = season
            self.reference = reference
            self.audio = audio
            self.subtitle = subtitle
        }
    }

    public nonisolated struct Season: Sendable, Equatable, Codable {
        public var index: Int
        public var title: String
        public var count: Int
    }

    public nonisolated struct Episode: Sendable, Equatable, Codable {
        public var ratingKey: String
        public var label: String
    }

    public nonisolated struct Track: Sendable, Equatable, Codable {
        public var id: Int
        public var label: String
        public var external: Bool
    }

    /// Everything the dialog renders for a query.
    public nonisolated struct View: Sendable, Equatable, Codable {
        public var total: Int
        public var seasons: [Season]
        public var scope: [Episode]
        public var reference: String?
        public var audio: [Track]
        public var subtitles: [Track]
        public var audioName: String?
        public var subtitleName: String?
        public var nothingChosen: Bool
        public var plan: Plan
    }
}
