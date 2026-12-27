// The "App" commands: state, settings and opening links.

import Foundation
import PlexKit

extension Commands {
    /// The settings the front end shows.
    public struct AppSettings: Sendable, Equatable {
        public var player: PlayerSettings
        public var ui: UiSettings
        /// `system`, `on` or `off`.
        public var reduceMotion = "system"
    }

    public static func snapshot(_ app: AppState) -> Snapshot {
        app.snapshotNow()
    }

    public static func info(_ app: AppState) -> Ops.Setup.Info {
        Ops.Setup.info(app.paths)
    }

    public static func settings(_ app: AppState) -> AppSettings {
        let s = (try? app.callNow("settings", as: JSONValue.self)) ?? .null
        return AppSettings(
            player: (try? PlayerSettings(json: s["player"] ?? .null)) ?? PlayerSettings(),
            ui: (try? UiSettings(json: s["ui"] ?? .null)) ?? UiSettings(),
            reduceMotion: s["app"]?["reduce_motion"]?.stringValue ?? "system")
    }

    /// Change some player settings: `player` holds the changed keys (`["continuous": false]`).
    public static func setPlayerSettings(_ app: AppState, player: JSONValue) throws {
        try app.runNow("set_player_settings", ["player": player])
    }

    /// Change some appearance settings: `ui` holds the changed keys (`["accent": "amber"]`).
    public static func setUiSettings(_ app: AppState, ui: JSONValue) throws {
        try app.runNow("set_ui_settings", ["ui": ui])
    }

    public static func openUrl(_ host: any Host, url: String) async throws {
        try await host.openUrl(url)
    }
}
