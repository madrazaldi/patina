// Downloads, as the core keeps them (crates/core/src/downloads.rs): it fetches the queue in
// order into `Paths.downloads` and pushes the list as `CoreEvent.downloads`. The transfers run
// while the app is open; they resume where they stopped when it opens again.

import Foundation
import PlexKit

public nonisolated struct Download: Sendable, Equatable, Codable {
    public var id: String
    public var serverId: String
    public var serverName: String
    public var item: Metadata
    /// Where the file is (or will be).
    public var file: String?
    /// The artwork saved with it, to show offline.
    public var poster: String?
    public var size: Int
    public var received: Int
    public var state: Downloads.State
    public var error: String?
    public var addedAt: Int
    /// The account it was downloaded with; another account's downloads aren't shown.
    public var account: String
    public var validator: String?
    public var sourceKey: String?
    /// The smart download policy that added it.
    public var policy: String?

    public init(
        id: String, serverId: String, serverName: String, item: Metadata, file: String? = nil, poster: String? = nil,
        size: Int = 0, received: Int = 0, state: Downloads.State = .queued, error: String? = nil, addedAt: Int = 0,
        account: String = "", validator: String? = nil, sourceKey: String? = nil, policy: String? = nil
    ) {
        self.id = id
        self.serverId = serverId
        self.serverName = serverName
        self.item = item
        self.file = file
        self.poster = poster
        self.size = size
        self.received = received
        self.state = state
        self.error = error
        self.addedAt = addedAt
        self.account = account
        self.validator = validator
        self.sourceKey = sourceKey
        self.policy = policy
    }

    private enum Keys: String, CodingKey {
        case id, serverId, serverName, item, file, poster, size, received, state, error, addedAt, account, validator
        case sourceKey, policy
    }

    /// Fields older versions didn't write take their defaults, as in the core.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        id = try c.decode(String.self, forKey: .id)
        serverId = try c.decode(String.self, forKey: .serverId)
        serverName = try c.decode(String.self, forKey: .serverName)
        item = try c.decode(Metadata.self, forKey: .item)
        file = try c.decodeIfPresent(String.self, forKey: .file)
        poster = try c.decodeIfPresent(String.self, forKey: .poster)
        size = try c.decode(Int.self, forKey: .size)
        received = try c.decode(Int.self, forKey: .received)
        state = try c.decode(Downloads.State.self, forKey: .state)
        error = try c.decodeIfPresent(String.self, forKey: .error)
        addedAt = try c.decode(Int.self, forKey: .addedAt)
        account = try c.decodeIfPresent(String.self, forKey: .account) ?? ""
        validator = try c.decodeIfPresent(String.self, forKey: .validator)
        sourceKey = try c.decodeIfPresent(String.self, forKey: .sourceKey)
        policy = try c.decodeIfPresent(String.self, forKey: .policy)
    }
}

public enum Downloads {
    public nonisolated enum State: String, Sendable, Codable {
        case queued, downloading, paused, done, failed
    }

    /// The downloads, read from the core.
    public static func list(_ paths: Paths) -> [Download] {
        guard let app = AppState.current else { return [] }
        return (try? app.callNow("downloads", as: [Download].self)) ?? []
    }

    /// For the app delegate's `application(_:handleEventsForBackgroundURLSession:completionHandler:)`.
    /// The core's transfers don't use a background session, so there is never one to finish.
    @discardableResult
    public nonisolated static func handleBackgroundEvents(identifier: String, completion: @escaping @Sendable () -> Void)
        -> Bool
    {
        false
    }
}
