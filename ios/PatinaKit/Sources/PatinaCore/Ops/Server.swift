// Server administration: activity, overview, settings, accounts, libraries and statistics
// (crates/core/src/ops/server.rs).

import Foundation
import PlexKit

extension Ops {
    public enum Server {
        public nonisolated struct Tasks: Sendable, Equatable, Codable {
            public var activities: [Activity]
            public var transcodes: [TranscodeSession]
        }

        public nonisolated struct Overview: Sendable, Equatable, Codable {
            public var version: String?
            public var platform: String?
            public var owner: String?
            public var plexPass: Bool
            public var machineIdentifier: String?
            public var transcoder: Bool
            public var connectedVia: String
            public var hostCpu: Double
            public var plexCpu: Double
            public var hostMemory: Double
            public var plexMemory: Double
            public var release: Release?
            public var canInstall: Bool
        }

        /// A server or library setting.
        public nonisolated struct Pref: Sendable, Equatable, Decodable {
            public struct Option: Sendable, Equatable {
                public var value: String
                public var label: String
            }

            public var id: String
            public var label: String
            public var summary: String?
            public var kind: String
            public var value: String
            public var options: [Option]
            public var advanced: Bool
            /// Plex's group id (`general`, `network`, `butler`, ...); empty for library settings.
            public var group: String

            public init(
                id: String, label: String, summary: String?, kind: String, value: String, options: [Option],
                advanced: Bool, group: String
            ) {
                self.id = id
                self.label = label
                self.summary = summary
                self.kind = kind
                self.value = value
                self.options = options
                self.advanced = advanced
                self.group = group
            }

            private enum Keys: String, CodingKey {
                case id, label, summary, kind, value, options, advanced, group
            }

            /// Options come as `[value, label]` pairs.
            public init(from decoder: any Decoder) throws {
                let c = try decoder.container(keyedBy: Keys.self)
                id = try c.decode(String.self, forKey: .id)
                label = try c.decode(String.self, forKey: .label)
                summary = try c.decodeIfPresent(String.self, forKey: .summary)
                kind = try c.decode(String.self, forKey: .kind)
                value = try c.decode(String.self, forKey: .value)
                options = try c.decode([[String]].self, forKey: .options).compactMap { pair in
                    pair.count == 2 ? Option(value: pair[0], label: pair[1]) : nil
                }
                advanced = try c.decode(Bool.self, forKey: .advanced)
                group = try c.decode(String.self, forKey: .group)
            }
        }

        /// Server settings that belong together, as Plex groups them.
        public nonisolated struct PrefGroup: Sendable, Equatable, Decodable {
            public var id: String
            public var label: String
            public var prefs: [Pref]
        }

        /// A butler task with the setting that turns its scheduled runs on and off.
        @dynamicMemberLookup
        public nonisolated struct ScheduledTask: Sendable, Equatable, Decodable {
            public var task: ButlerTask
            public var pref: Pref?

            public subscript<T>(dynamicMember key: KeyPath<ButlerTask, T>) -> T {
                task[keyPath: key]
            }

            private enum Keys: String, CodingKey { case pref }

            /// The task's fields sit beside `pref` (serde `flatten`).
            public init(from decoder: any Decoder) throws {
                task = try ButlerTask(from: decoder)
                pref = try decoder.container(keyedBy: Keys.self).decodeIfPresent(Pref.self, forKey: .pref)
            }
        }

        public nonisolated struct Maintenance: Sendable, Equatable, Decodable {
            /// Butler settings that aren't one task's switch, like the maintenance window.
            public var schedule: [Pref]
            public var tasks: [ScheduledTask]
        }

        public nonisolated struct UsersDevices: Sendable, Equatable, Codable {
            public var accounts: [Account]
            public var devices: [Device]
            public var clients: [ServerDevice]
            public var friends: [Friend]
        }

        public nonisolated struct Choices: Sendable, Equatable, Decodable {
            public struct Agent: Sendable, Equatable {
                public var identifier: String
                public var title: String
            }

            public var agents: [Agent]
            public var scanners: [String]

            private enum Keys: String, CodingKey { case agents, scanners }

            /// Agents come as `[identifier, title]` pairs.
            public init(from decoder: any Decoder) throws {
                let c = try decoder.container(keyedBy: Keys.self)
                agents = try c.decode([[String]].self, forKey: .agents).compactMap { pair in
                    pair.count == 2 ? Agent(identifier: pair[0], title: pair[1]) : nil
                }
                scanners = try c.decode([String].self, forKey: .scanners)
            }
        }

        public nonisolated struct LibraryForm: Sendable, Equatable, Codable {
            public var name: String
            public var kind: String
            public var agent: String
            public var scanner: String
            public var language: String
            public var locations: [String]

            public init(name: String, kind: String, agent: String, scanner: String, language: String, locations: [String]) {
                self.name = name
                self.kind = kind
                self.agent = agent
                self.scanner = scanner
                self.language = language
                self.locations = locations
            }
        }

        public nonisolated struct Bucket: Sendable, Equatable, Codable {
            public var at: Int
            public var lan: Int
            public var wan: Int
        }

        public nonisolated struct Usage: Sendable, Equatable, Codable {
            public var name: String
            public var bytes: Int
        }

        public nonisolated struct Stats: Sendable, Equatable, Codable {
            /// Bytes streamed per time bucket, oldest first.
            public var bandwidth: [Bucket]
            /// Bytes streamed per account, most first.
            public var accounts: [Usage]
            /// Bytes streamed per device, most first.
            public var devices: [Usage]
            public var plays: Int
            public var playSeconds: Int
        }
    }
}
