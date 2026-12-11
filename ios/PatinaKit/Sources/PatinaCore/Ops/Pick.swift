// "Pick something": a few films or shows to choose from (crates/core/src/ops/pick.rs).

import Foundation
import PlexKit

extension Ops {
    public enum Pick {
        public nonisolated enum Kind: String, Sendable, Equatable, Codable {
            case movie, show, any
        }

        /// `PickKind::parse`.
        public nonisolated static func parseKind(_ s: String) -> Kind? {
            switch s.lowercased() {
            case "movie", "movies", "film", "films": .movie
            case "show", "shows", "series", "tv": .show
            case "any", "all": .any
            default: nil
            }
        }

        /// What to watch. The defaults are an unwatched film, four candidates.
        public nonisolated struct Query: Sendable, Equatable, Encodable {
            public var kind: Kind = .movie
            /// Only things with something left to watch.
            public var unwatched = true
            /// Longest running time in minutes (a film, or one episode of a show).
            public var maxMinutes: Double?
            public var minMinutes: Double?
            /// Any of these genres (by name).
            public var genres: [String] = []
            /// Any of these content ratings ("PG-13", "TV-MA", ...).
            public var contentRatings: [String] = []
            /// Library section ids; empty means every movie and show library.
            public var sections: [String] = []
            public var yearMin: Int?
            public var yearMax: Int?
            /// Lowest audience rating, 0 to 10.
            public var minRating: Double?
            /// How many candidates to return.
            public var count = 4
            /// Rating keys shown before, so a reroll offers something new.
            public var exclude: [String] = []

            public init(
                kind: Kind = .movie, unwatched: Bool = true, maxMinutes: Double? = nil, minMinutes: Double? = nil,
                genres: [String] = [], contentRatings: [String] = [], sections: [String] = [], yearMin: Int? = nil,
                yearMax: Int? = nil, minRating: Double? = nil, count: Int = 4, exclude: [String] = []
            ) {
                self.kind = kind
                self.unwatched = unwatched
                self.maxMinutes = maxMinutes
                self.minMinutes = minMinutes
                self.genres = genres
                self.contentRatings = contentRatings
                self.sections = sections
                self.yearMin = yearMin
                self.yearMax = yearMax
                self.minRating = minRating
                self.count = count
                self.exclude = exclude
            }

            private enum Keys: String, CodingKey {
                case kind, unwatched, maxMinutes, minMinutes, genres, contentRatings, sections, yearMin, yearMax
                case minRating, count, exclude
            }

            /// The core counts minutes in whole numbers.
            public func encode(to encoder: any Encoder) throws {
                var c = encoder.container(keyedBy: Keys.self)
                try c.encode(kind, forKey: .kind)
                try c.encode(unwatched, forKey: .unwatched)
                try c.encodeIfPresent(maxMinutes.map { Int(max($0, 0).rounded()) }, forKey: .maxMinutes)
                try c.encodeIfPresent(minMinutes.map { Int(max($0, 0).rounded()) }, forKey: .minMinutes)
                try c.encode(genres, forKey: .genres)
                try c.encode(contentRatings, forKey: .contentRatings)
                try c.encode(sections, forKey: .sections)
                try c.encodeIfPresent(yearMin, forKey: .yearMin)
                try c.encodeIfPresent(yearMax, forKey: .yearMax)
                try c.encodeIfPresent(minRating, forKey: .minRating)
                try c.encode(max(count, 0), forKey: .count)
                try c.encode(exclude, forKey: .exclude)
            }
        }

        public nonisolated struct Result: Sendable, Equatable, Codable {
            public var items: [Metadata]
            /// How many titles fit the query in the libraries searched (a lower bound when a
            /// library has more than one sample page of them).
            public var matches: Int
            /// How many of those have not been offered yet.
            public var remaining: Int
            /// Everything that fits was already offered, so the choice started over.
            public var wrapped: Bool
            /// Names of the libraries that were searched.
            public var libraries: [String]
        }

        public nonisolated struct Section: Sendable, Equatable, Codable {
            public var id: String
            public var title: String
            /// `movie` or `show`.
            public var kind: String
        }

        /// The choices the form offers.
        public nonisolated struct Options: Sendable, Equatable, Codable {
            public var sections: [Section]
            public var genres: [String]
            public var contentRatings: [String]
        }
    }
}
