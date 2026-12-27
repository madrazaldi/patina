// The "Screens and settings every front end shares" commands.

import Foundation
import PlexKit

extension Commands {
    /// The screens to list in the sidebar, and what the first launch should offer.
    public static func screenMenu(_ app: AppState) -> CoreScreen.Menu {
        (try? app.callNow("screen_menu")) ?? CoreScreen.Menu()
    }

    public static func screen(_ app: AppState, id: String) async throws -> CoreScreen {
        try await app.call("screen", ["id": id])
    }

    /// Carry out an action of a screen, a row or an item's menu.
    public static func screenAct(_ app: AppState, id: String) async throws -> CoreScreen.Outcome {
        try await app.call("screen_act", ["id": id])
    }

    /// What the core adds to an item's menu.
    public static func itemActions(_ app: AppState, item: Metadata) -> [CoreScreen.Action] {
        (try? app.callNow("item_actions", ["item": item])) ?? []
    }

    /// The settings every front end has, grouped.
    public static func form(_ app: AppState) -> [FormField.Group] {
        (try? app.callNow("form")) ?? []
    }

    public static func setForm(_ app: AppState, key: String, value: JSONValue) throws {
        try app.runNow("set_form", ["key": key, "value": value])
    }

    /// Tell the core how the device is connected.
    public static func setLink(_ app: AppState, link: NetworkLink) {
        try? app.runNow("set_link", ["link": link])
    }

    /// The server's preview picture (JPEG) at `ms` of what plays, if it made some.
    public static func seekPreview(_ app: AppState, ms: Int) async -> Data? {
        await app.seekPreview(ms: ms)
    }
}
