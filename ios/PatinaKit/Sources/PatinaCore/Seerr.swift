// Seerr: request movies and shows the server doesn't have yet, and follow or manage requests.
// The Rust core (crates/core/src/seerr) talks to the instance; these are the shapes it
// hands the app, decoded from its JSON. The API key and session never leave the core.

import Foundation
import PlexKit
import SeerrKit

/// Where a title stands in Seerr (its `MediaStatus`); `nil` when nobody has requested it.
public nonisolated enum Availability: String, Sendable, Equatable, Codable {
    case unknown, pending, processing, partial, available, blocklisted, deleted
}

/// A request's own state (`MediaRequestStatus`).
public nonisolated enum RequestState: String, Sendable, Equatable, Codable {
    case pending, approved, declined, failed, completed
}

public nonisolated struct SeerrTitle: Sendable, Equatable, Codable {
    public var mediaType: SeerrMediaType
    public var tmdbId: Int
    public var title: String
    public var year: Int?
    public var overview: String
    public var poster: String?
    public var backdrop: String?
    /// TMDB vote average, 0–10.
    public var rating: Double?
    public var status: Availability?
    public var status4k: Availability?
    /// Rating key of the copy on the Plex server Seerr syncs with, once available (checked
    /// against this server in `details`).
    public var ratingKey: String?
}

public nonisolated struct SeerrSeason: Sendable, Equatable, Codable {
    public var number: Int
    public var name: String
    public var episodes: Int?
    public var airDate: String?
    public var status: Availability?
    public var status4k: Availability?
    /// State of the newest open request covering it, if any.
    public var requested: RequestState?
    public var requested4k: RequestState?
}

public nonisolated struct SeerrRequest: Sendable, Equatable, Codable {
    public var id: Int
    public var state: RequestState
    public var mediaType: SeerrMediaType
    public var tmdbId: Int
    public var title: String
    public var year: Int?
    public var poster: String?
    public var is4k: Bool
    public var seasons: [Int]
    public var requestedBy: String
    /// Requested by the signed-in Seerr user.
    public var mine: Bool
    public var createdAt: String?
    /// Availability of the title itself.
    public var status: Availability?
}

/// A title's page: the `SeerrTitle` fields (read through, `details.title`) and more.
@dynamicMemberLookup
public nonisolated struct SeerrDetails: Sendable, Equatable, Decodable {
    public var base: SeerrTitle
    public var tagline: String
    public var genres: [String]
    /// Minutes (an episode's, for shows).
    public var runtime: Int?
    public var tvdbId: Int?
    public var seasons: [SeerrSeason]
    public var requests: [SeerrRequest]

    public subscript<T>(dynamicMember key: KeyPath<SeerrTitle, T>) -> T {
        base[keyPath: key]
    }

    private enum Keys: String, CodingKey {
        case tagline, genres, runtime, tvdbId, seasons, requests
    }

    // The core flattens the title's fields into the details.
    public init(from decoder: any Decoder) throws {
        base = try SeerrTitle(from: decoder)
        let c = try decoder.container(keyedBy: Keys.self)
        tagline = try c.decodeIfPresent(String.self, forKey: .tagline) ?? ""
        genres = try c.decodeIfPresent([String].self, forKey: .genres) ?? []
        runtime = try c.decodeIfPresent(Int.self, forKey: .runtime)
        tvdbId = try c.decodeIfPresent(Int.self, forKey: .tvdbId)
        seasons = try c.decodeIfPresent([SeerrSeason].self, forKey: .seasons) ?? []
        requests = try c.decodeIfPresent([SeerrRequest].self, forKey: .requests) ?? []
    }
}

public nonisolated struct SeerrPage<T: Sendable & Equatable & Decodable>: Sendable, Equatable, Decodable {
    public var page: Int
    public var pages: Int
    public var results: [T]
}

/// What the signed-in Seerr user may do.
public nonisolated struct SeerrCan: Sendable, Equatable, Codable {
    public var requestMovie: Bool
    public var requestTv: Bool
    public var request4kMovie: Bool
    public var request4kTv: Bool
    /// Choose the Radarr/Sonarr server, quality profile and folder.
    public var advanced: Bool
    /// Approve, decline, retry and delete anyone's requests.
    public var manage: Bool
}

public nonisolated struct SeerrStatus: Sendable, Equatable, Codable {
    public struct User: Sendable, Equatable, Codable {
        public var id: Int
        public var name: String
        public var avatar: String?
    }

    public var url: String
    /// How Patina signs in.
    public var auth: SeerrClient.AuthKind
    public var version: String?
    public var user: User
    public var can: SeerrCan
}

/// The instance as configured, without talking to it.
public nonisolated struct SeerrConfig: Sendable, Equatable, Codable {
    public var url: String
    public var auth: SeerrClient.AuthKind
}

public enum Seerr {
    public nonisolated struct RequestOptionServer: Sendable, Equatable {
        public struct RootFolder: Sendable, Equatable {
            public var path: String
            public var freeSpace: Int?
        }

        public var id: Int
        public var name: String
        public var isDefault: Bool
        public var activeProfileId: Int?
        public var activeDirectory: String?
        public var profiles: [RawServiceDetails.Profile]
        public var rootFolders: [RootFolder]
    }

    public nonisolated struct NewRequest: Sendable, Equatable {
        public var mediaType: SeerrMediaType
        public var tmdbId: Int
        public var tvdbId: Int?
        public var seasons: [Int]?
        public var is4k: Bool
        public var serverId: Int?
        public var profileId: Int?
        public var rootFolder: String?

        public init(
            mediaType: SeerrMediaType, tmdbId: Int, tvdbId: Int? = nil, seasons: [Int]? = nil, is4k: Bool = false,
            serverId: Int? = nil, profileId: Int? = nil, rootFolder: String? = nil
        ) {
            self.mediaType = mediaType
            self.tmdbId = tmdbId
            self.tvdbId = tvdbId
            self.seasons = seasons
            self.is4k = is4k
            self.serverId = serverId
            self.profileId = profileId
            self.rootFolder = rootFolder
        }
    }

public enum Seerr {
    public nonisolated struct RequestOptionServer: Sendable, Equatable, Decodable {
        public struct RootFolder: Sendable, Equatable, Decodable {
            public var path: String
            public var freeSpace: Int?

            private enum Keys: String, CodingKey { case path, freeSpace }

            public init(from decoder: any Decoder) throws {
                let c = try decoder.container(keyedBy: Keys.self)
                path = try c.decode(String.self, forKey: .path)
                // The core sends bytes as a float.
                freeSpace = try c.decodeIfPresent(Double.self, forKey: .freeSpace).map { Int($0) }
            }
        }

        public var id: Int
        public var name: String
        public var isDefault: Bool
        public var activeProfileId: Int?
        public var activeDirectory: String?
        public var profiles: [RawServiceDetails.Profile]
        public var rootFolders: [RootFolder]
    }

    public nonisolated struct NewRequest: Sendable, Equatable, Encodable {
        public var mediaType: SeerrMediaType
        public var tmdbId: Int
        public var tvdbId: Int?
        public var seasons: [Int]?
        public var is4k: Bool
        public var serverId: Int?
        public var profileId: Int?
        public var rootFolder: String?

        public init(
            mediaType: SeerrMediaType, tmdbId: Int, tvdbId: Int? = nil, seasons: [Int]? = nil, is4k: Bool = false,
            serverId: Int? = nil, profileId: Int? = nil, rootFolder: String? = nil
        ) {
            self.mediaType = mediaType
            self.tmdbId = tmdbId
            self.tvdbId = tvdbId
            self.seasons = seasons
            self.is4k = is4k
            self.serverId = serverId
            self.profileId = profileId
            self.rootFolder = rootFolder
        }
    }

    /// Filters for `Commands.seerrRequests`.
    public nonisolated static let REQUEST_FILTERS = ["all", "pending", "approved", "processing", "available", "unavailable", "failed"]
}
