// The "Activity" and "Server administration" commands.

import Foundation
import PlexKit

extension Commands {
    /// Library maintenance (`section_action`).
    public enum SectionAction: String, Sendable {
        /// Look for new files.
        case scan
        /// Re-download metadata.
        case refresh
        case analyze
        case emptyTrash
    }

    /// Server maintenance (`server_action`).
    public enum ServerAction: String, Sendable {
        case scanAll, cleanBundles, optimizeDatabase
    }

    /// What `saveDiagnostics` saves.
    public enum Diagnostics: String, Sendable {
        case logs, database
    }

    // MARK: Activity

    /// Playback sessions on the server.
    public static func sessions(_ app: AppState) async throws -> [Metadata] {
        try await app.call("sessions")
    }

    public static func terminateSession(_ app: AppState, id: String) async throws {
        try await app.run("terminate_session", ["id": id])
    }

    /// Page `page` of the server's watch history, newest first.
    public static func history(_ app: AppState, page: Int) async throws -> Ops.Lists.HistoryPage {
        try await app.call("history", ["page": page])
    }

    /// Delete a history entry by its `historyKey`.
    public static func deleteHistory(_ app: AppState, key: String) async throws {
        try await app.run("delete_history", ["key": key])
    }

    /// Background activities and transcoder sessions.
    public static func tasks(_ app: AppState) async throws -> Ops.Server.Tasks {
        try await app.call("tasks")
    }

    public static func cancelActivity(_ app: AppState, uuid: String) async throws {
        try await app.run("cancel_activity", ["uuid": uuid])
    }

    /// Stop a transcoder session by its key.
    public static func killTranscode(_ app: AppState, key: String) async throws {
        try await app.run("kill_transcode", ["key": key])
    }

    // MARK: Server administration

    public static func serverOverview(_ app: AppState) async throws -> Ops.Server.Overview {
        try await app.call("server_overview")
    }

    public static func checkForUpdates(_ app: AppState) async throws {
        try await app.run("check_for_updates")
    }

    public static func applyUpdate(_ app: AppState, tonight: Bool = false) async throws {
        try await app.run("apply_update", ["tonight": tonight])
    }

    public static func sectionAction(_ app: AppState, id: String, action: SectionAction) async throws {
        try await app.run("section_action", ["id": id, "action": action.rawValue])
    }

    public static func serverAction(_ app: AppState, action: ServerAction) async throws {
        try await app.run("server_action", ["action": action.rawValue])
    }

    /// The butler's tasks with their switches, and the maintenance window.
    public static func maintenance(_ app: AppState) async throws -> Ops.Server.Maintenance {
        try await app.call("maintenance")
    }

    public static func butlerTask(_ app: AppState, name: String, start: Bool) async throws {
        try await app.run("butler_task", ["name": name, "start": start])
    }

    /// The server's settings by group (scheduled-task settings are in `maintenance`).
    public static func prefs(_ app: AppState) async throws -> [Ops.Server.PrefGroup] {
        try await app.call("prefs")
    }

    public static func setPref(_ app: AppState, id: String, value: String) async throws {
        try await app.run("set_pref", ["id": id, "value": value])
    }

    public static func usersDevices(_ app: AppState) async throws -> Ops.Server.UsersDevices {
        try await app.call("users_devices")
    }

    // MARK: Server administration: libraries, stats, diagnostics

    /// Agents and scanners for a new library of `kind` (`movie`, `show`, `artist`, `photo`).
    public static func libraryChoices(_ app: AppState, kind: String) async throws -> Ops.Server.Choices {
        try await app.call("library_choices", ["kind": kind])
    }

    public static func createLibrary(_ app: AppState, form: Ops.Server.LibraryForm) async throws {
        try await app.run("create_library", ["form": form])
    }

    /// Rename a library and/or change its folders.
    public static func editLibrary(_ app: AppState, id: String, name: String, locations: [String]) async throws {
        try await app.run("edit_library", ["id": id, "name": name, "locations": locations])
    }

    public static func deleteLibrary(_ app: AppState, id: String) async throws {
        try await app.run("delete_library", ["id": id])
    }

    public static func cancelScan(_ app: AppState, id: String) async throws {
        try await app.run("cancel_scan", ["id": id])
    }

    public static func libraryPrefs(_ app: AppState, id: String) async throws -> [Ops.Server.Pref] {
        try await app.call("library_prefs", ["id": id])
    }

    public static func setLibraryPref(_ app: AppState, id: String, pref: String, value: String) async throws {
        try await app.run("set_library_pref", ["id": id, "pref": pref, "value": value])
    }

    public static func butlerAll(_ app: AppState, start: Bool) async throws {
        try await app.run("butler_all", ["start": start])
    }

    /// Bandwidth and plays since `since` (unix seconds). `timespan` is Plex's bucket size
    /// code: 6 for hours, 4 for days.
    public static func serverStats(_ app: AppState, timespan: Int, since: Int) async throws -> Ops.Server.Stats {
        try await app.call("server_stats", ["timespan": timespan, "since": since])
    }

    /// Save the server's logs or database to the downloads folder (Documents/Downloads, in the
    /// Files app). Returns the file, for a share sheet.
    public static func saveDiagnostics(_ app: AppState, what: Diagnostics) async throws -> URL {
        let path: String = try await app.call("save_diagnostics", ["what": what.rawValue])
        return URL(fileURLWithPath: path)
    }
}
