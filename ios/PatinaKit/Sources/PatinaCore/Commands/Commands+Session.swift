// The "Session" commands: signing in, servers and Plex Home users.

import Foundation
import PlexKit

extension Commands {
    public static func retry(_ app: AppState) async {
        try? await app.run("retry")
    }

    /// Start a PIN sign-in; strong PINs open the browser straight away.
    public static func startPin(_ app: AppState, _ host: any Host, strong: Bool) async throws -> Session.NewPin {
        let pin: Session.NewPin = try await app.call("start_pin", ["strong": strong])
        if strong { Task { try? await host.openUrl(pin.url) } }
        return pin
    }

    /// Wait for a PIN to be approved and sign in. Returns early if cancelled.
    public static func completePin(_ app: AppState, id: Int, attempt: Int) async throws {
        try await app.run("complete_pin", ["id": id, "attempt": attempt])
    }

    public static func cancelPin(_ app: AppState) {
        try? app.runNow("cancel_pin")
    }

    public static func passwordSignIn(_ app: AppState, login: String, password: String, code: String? = nil)
        async throws
    {
        try await app.run("password_sign_in", ["login": login, "password": password, "code": code])
    }

    public static func signInManual(_ app: AppState, url: String, token: String) async throws {
        try await app.run("sign_in_manual", ["url": url, "token": token])
    }

    public static func pickServer(_ app: AppState, id: String) async {
        try? await app.run("pick_server", ["id": id])
    }

    public static func switchServer(_ app: AppState, id: String) async throws {
        try await app.run("switch_server", ["id": id])
    }

    public static func switchUser(_ app: AppState, uuid: String, pin: String? = nil) async throws {
        try await app.run("switch_user", ["uuid": uuid, "pin": pin])
    }

    public static func signOut(_ app: AppState) {
        try? app.runNow("sign_out")
    }

    public static func reloadSections(_ app: AppState) async throws {
        try await app.run("reload_sections")
    }

    public static func homeUsers(_ app: AppState) async throws -> [HomeUser] {
        try await app.call("home_users")
    }
}
