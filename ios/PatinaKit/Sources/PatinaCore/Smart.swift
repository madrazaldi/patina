// Smart downloads: keep the next few unwatched items of a show, season or playlist on the
// device, as the core does it (crates/core/src/smart.rs).

import Foundation
import PlexKit

nonisolated private let log = logger("smart")

public enum Smart {
    /// What a policy keeps downloaded.
    public nonisolated enum Target: String, Codable, Sendable {
        case show, season, playlist
    }

    public nonisolated static func targetLabel(_ t: Target) -> String {
        t.rawValue
    }

    public nonisolated struct Policy: Codable, Sendable, Equatable {
        public var id: String
        /// Account and server the policy belongs to; it is inert anywhere else.
        public var account: String
        public var serverId: String
        public var serverName: String
        /// The show, season or playlist.
        public var ratingKey: String
        public var target: Target
        public var title: String
        /// How many unwatched items to keep downloaded.
        public var keep: Int
        /// Remove downloads this policy fetched once they are watched.
        public var deleteWatched: Bool
        public var enabled: Bool

        public init(
            id: String, account: String, serverId: String, serverName: String, ratingKey: String, target: Target,
            title: String, keep: Int, deleteWatched: Bool, enabled: Bool
        ) {
            self.id = id
            self.account = account
            self.serverId = serverId
            self.serverName = serverName
            self.ratingKey = ratingKey
            self.target = target
            self.title = title
            self.keep = keep
            self.deleteWatched = deleteWatched
            self.enabled = enabled
        }
    }

    public nonisolated static let MAX_KEEP = 50

    /// What a reconcile did.
    public nonisolated struct Report: Sendable, Equatable, Codable {
        public var added = 0
        public var removed = 0
        /// Items not queued because the storage budget is full.
        public var overBudget = 0
        public var errors: [String] = []
    }

    /// For the app's `BGAppRefreshTask` (`io.github.madrazaldi.patina.smart-downloads`): wait
    /// for the launch to connect and bring the downloads in line with the policies. The core
    /// fetches what this queues while the app runs. The app schedules the next refresh.
    public static func backgroundRefresh(_ app: AppState) async {
        let started = ContinuousClock.now
        // A launch into the background is still restoring the session.
        while ContinuousClock.now - started < .seconds(15) {
            switch app.snapshotNow().stage {
            case .ready: break
            case .booting, .connecting: try? await Task.sleep(for: .milliseconds(250)); continue
            default: return
            }
            break
        }
        guard app.snapshotNow().session != nil else { return }
        do {
            let report = try await app.call("run_smart_downloads", as: Report.self)
            for e in report.errors { log.debug("smart downloads: \(e)") }
        } catch {
            log.debug("smart downloads: \(errorText(error))")
        }
    }

    /// A policy as front ends show it.
    @dynamicMemberLookup
    public nonisolated struct PolicyView: Sendable, Equatable, Decodable {
        public var policy: Policy
        /// Belongs to the connected account and server (others wait until you switch to them).
        public var active: Bool
        /// Files this policy fetched, and their size.
        public var downloads: Int
        public var bytes: Int

        public subscript<T>(dynamicMember key: KeyPath<Policy, T>) -> T {
            policy[keyPath: key]
        }

        private enum Keys: String, CodingKey { case active, downloads, bytes }

        /// The policy's fields sit beside the rest (serde `flatten`).
        public init(from decoder: any Decoder) throws {
            policy = try Policy(from: decoder)
            let c = try decoder.container(keyedBy: Keys.self)
            active = try c.decode(Bool.self, forKey: .active)
            downloads = try c.decode(Int.self, forKey: .downloads)
            bytes = try c.decode(Int.self, forKey: .bytes)
        }
    }

    public nonisolated struct Overview: Sendable, Equatable, Decodable {
        public var policies: [PolicyView]
        /// Storage budget in bytes; `nil` when unlimited.
        public var budget: Int?
        /// Bytes of every download on this device.
        public var used: Int

        public static let empty = Overview(policies: [], budget: nil, used: 0)
    }

    public static func overview(_ app: AppState) -> Overview {
        (try? app.callNow("smart_downloads", as: Overview.self)) ?? .empty
    }

    /// What to change in a policy; unset fields stay.
    public nonisolated struct Patch: Sendable, Equatable, Encodable {
        public var keep: Int?
        public var deleteWatched: Bool?
        public var enabled: Bool?

        public init(keep: Int? = nil, deleteWatched: Bool? = nil, enabled: Bool? = nil) {
            self.keep = keep
            self.deleteWatched = deleteWatched
            self.enabled = enabled
        }
    }
}
