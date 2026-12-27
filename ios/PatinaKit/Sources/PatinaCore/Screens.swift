// The screens and settings the core describes for every front end (crates/core/src/screens.rs
// and form.rs): posters, rows, charts and form fields with ids the core acts on. The app draws
// them (PatinaUI's CoreScreen.swift and SharedSettings.swift) and holds none of their logic.

import Foundation
import PlexKit

public nonisolated struct CoreScreen: Sendable, Equatable, Decodable {
    public var id: String
    public var title: String
    public var subtitle: String?
    public var actions: [Action]
    public var sections: [Section]

    public nonisolated struct Section: Sendable, Equatable, Decodable {
        public var title: String
        public var note: String?
        public var actions: [Action]
        public var body: Body
    }

    public nonisolated enum Body: Sendable, Equatable, Decodable {
        /// Posters; `more` is the screen that holds the next ones.
        case shelf(cards: [Card], more: String?)
        case rows([Row])
        /// A bar chart, in hours.
        case bars([Bar])
        /// One value per day, whole weeks from a Monday.
        case days([Bar])

        private enum Keys: String, CodingKey { case kind, content }
        private struct Shelf: Decodable {
            var cards: [Card]
            var more: String?
        }

        public init(from decoder: any Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "shelf":
                let s = try c.decode(Shelf.self, forKey: .content)
                self = .shelf(cards: s.cards, more: s.more)
            case "bars": self = .bars(try c.decode([Bar].self, forKey: .content))
            case "days": self = .days(try c.decode([Bar].self, forKey: .content))
            default: self = .rows(try c.decode([Row].self, forKey: .content))
            }
        }
    }

    public nonisolated struct Card: Sendable, Equatable, Decodable {
        public var item: Metadata
        /// Why it is here, or which servers have it.
        public var note: String
    }

    public nonisolated struct Bar: Sendable, Equatable, Decodable {
        /// `2026-03-01`, `2026-03` or `2026`.
        public var label: String
        public var hours: Double
    }

    public nonisolated enum Tone: String, Sendable, Decodable {
        case plain, good, warning, bad
    }

    public nonisolated struct Row: Sendable, Equatable, Decodable {
        public var label: String
        public var detail: String
        public var value: String
        /// 0 to 1, drawn as a bar under the row.
        public var fraction: Double?
        public var tone: Tone
        /// Opens this title.
        public var item: Metadata?
        /// The first is what choosing the row does.
        public var actions: [Action]
    }

    public nonisolated struct Action: Sendable, Equatable, Decodable, Identifiable {
        public var id: String
        public var label: String
        public var selected: Bool
        /// Ask this first.
        public var confirm: String?

        public init(id: String, label: String, selected: Bool = false, confirm: String? = nil) {
            self.id = id
            self.label = label
            self.selected = selected
            self.confirm = confirm
        }
    }

    /// What to do after an action.
    public nonisolated struct Outcome: Sendable, Equatable, Decodable {
        public var toast: String?
        public var screen: String?
        public var url: String?
        public var reload: Bool
    }

    /// The screens to offer in navigation.
    public nonisolated struct Menu: Sendable, Equatable, Decodable {
        public nonisolated struct Entry: Sendable, Hashable, Decodable, Identifiable {
            public var id: String
            public var title: String
            public var about: String
        }

        public var entries: [Entry] = []
        /// The setup guide was not finished yet.
        public var setup = false
        /// The libraries of the last session can be browsed without a connection.
        public var offline = false

        public init() {}
    }
}

/// A settings field every front end shows (crates/core/src/form.rs).
public nonisolated struct FormField: Sendable, Equatable, Decodable, Identifiable {
    public nonisolated enum Control: Sendable, Equatable, Decodable {
        case toggle
        /// Value and label of each choice.
        case choice([[String]])
        case number(min: Int, max: Int, step: Int, unit: String)
        case text(placeholder: String)

        private enum Keys: String, CodingKey { case kind, options, min, max, step, unit, placeholder }

        public init(from decoder: any Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            switch try c.decode(String.self, forKey: .kind) {
            case "choice": self = .choice(try c.decode([[String]].self, forKey: .options))
            case "number":
                self = .number(
                    min: try c.decode(Int.self, forKey: .min), max: try c.decode(Int.self, forKey: .max),
                    step: try c.decode(Int.self, forKey: .step), unit: try c.decode(String.self, forKey: .unit))
            case "text": self = .text(placeholder: try c.decode(String.self, forKey: .placeholder))
            default: self = .toggle
            }
        }
    }

    public var key: String
    public var label: String
    public var help: String
    public var control: Control
    public var value: JSONValue

    public var id: String { key }

    /// The value as the choices write it.
    public var text: String {
        switch value {
        case .string(let s): s
        case .bool(let b): b ? "true" : "false"
        case .number(let n): String(Int(n))
        default: ""
        }
    }

    public nonisolated struct Group: Sendable, Equatable, Decodable, Identifiable {
        public var title: String
        public var fields: [FormField]
        public var id: String { title }
    }
}

/// How the device reaches the network, for "Wi-Fi only" and the choice of a version.
public nonisolated enum NetworkLink: String, Sendable, Encodable {
    case wifi, wired, cellular, offline, unknown
}

/// What to download, when not simply what the settings say.
public nonisolated struct DownloadOptions: Sendable, Equatable, Encodable {
    public var mediaIndex: Int?
    /// A quality preset id.
    public var quality: String?
    /// Start now, whatever the schedule and "Wi-Fi only" say.
    public var now: Bool

    public init(mediaIndex: Int? = nil, quality: String? = nil, now: Bool = false) {
        self.mediaIndex = mediaIndex
        self.quality = quality
        self.now = now
    }
}
