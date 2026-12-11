// The Seerr commands: discover and request titles, follow and manage requests.

import Foundation
import SeerrKit

extension Commands {
    /// The configured instance (`url`, `auth`), or `nil`; does not contact it.
    public static func seerrConfig(_ app: AppState) -> SeerrConfig? {
        (try? app.callNow("seerr_config", as: SeerrConfig?.self)) ?? nil
    }

    /// Contact the instance: version, the signed-in user and what they may do.
    public static func seerrStatus(_ app: AppState) async throws -> SeerrStatus {
        try await app.call("seerr_status")
    }

    /// Check and save an instance; an empty `apiKey` signs in with the Plex account, `nil`
    /// keeps the saved key.
    public static func seerrConnect(_ app: AppState, url: String, apiKey: String?) async throws -> SeerrStatus {
        try await app.call("seerr_connect", ["url": url, "apiKey": apiKey])
    }

    public static func seerrDisconnect(_ app: AppState) throws {
        try app.runNow("seerr_disconnect")
    }

    /// A discover list: `trending`, `movies`, `tv`, `upcoming-movies` or `upcoming-tv`.
    public static func seerrDiscover(_ app: AppState, list: String, page: Int = 1) async throws -> SeerrPage<SeerrTitle> {
        try await app.call("seerr_discover", ["list": list, "page": page])
    }

    public static func seerrSearch(_ app: AppState, query: String, page: Int = 1) async throws -> SeerrPage<SeerrTitle> {
        try await app.call("seerr_search", ["query": query, "page": page])
    }

    public static func seerrDetails(_ app: AppState, mediaType: SeerrMediaType, tmdbId: Int) async throws -> SeerrDetails {
        try await app.call("seerr_details", ["mediaType": mediaType, "tmdbId": tmdbId])
    }

    /// Request a movie, or seasons of a show. Returns the request's state.
    public static func seerrRequest(_ app: AppState, request: Seerr.NewRequest) async throws -> RequestState {
        try await app.call("seerr_request", ["request": request])
    }

    /// Radarr or Sonarr servers to choose from (advanced requests).
    public static func seerrRequestOptions(_ app: AppState, mediaType: SeerrMediaType, is4k: Bool) async throws
        -> [Seerr.RequestOptionServer]
    {
        try await app.call("seerr_request_options", ["mediaType": mediaType, "is4k": is4k])
    }

    /// Requests by `filter` (see `Seerr.REQUEST_FILTERS`), 20 a page; `mine` limits them to the user's own.
    public static func seerrRequests(_ app: AppState, filter: String = "all", page: Int = 1, mine: Bool = false)
        async throws -> SeerrPage<SeerrRequest>
    {
        try await app.call("seerr_requests", ["filter": filter, "page": page, "mine": mine])
    }

    /// `approve`, `decline`, `retry` or `delete` a request.
    public static func seerrRequestAction(_ app: AppState, id: Int, action: String) async throws {
        try await app.run("seerr_request_action", ["id": id, "action": action])
    }

    /// Open a title's page on the Seerr website.
    public static func seerrOpen(_ app: AppState, _ host: any Host, mediaType: SeerrMediaType, tmdbId: Int) async throws {
        let url: String = try await app.call("seerr_page_url", ["mediaType": mediaType, "tmdbId": tmdbId])
        try await host.openUrl(url)
    }
}
