// Artwork, through the core's disk cache (crates/core/src/images.rs): resized to the size
// asked for, from the current server or another server of the account.

import Foundation
import PlexKit

public enum Images {
    /// A server path or absolute URL resized to fit `width` by `height`, from the cache when
    /// it can be. `server` names another server of the account the artwork comes from
    /// (`Metadata.serverId`); `nil` is the current one.
    public static func data(_ app: AppState, source: String, width: Int = 300, height: Int = 450, server: String? = nil)
        async throws -> Data
    {
        let on = server.flatMap { $0.isEmpty ? nil : $0 }
        guard let data = await app.image(source, width: width, height: height, server: on) else {
            throw CoreError("Image not found.")
        }
        return data
    }

    /// Saved artwork of a download; works offline.
    public static func downloadData(_ app: AppState, id: String) async throws -> Data {
        guard let data = app.downloadPoster(id) else { throw CoreError("Image not found.") }
        return data
    }

    public nonisolated struct Pruned: Sendable, Equatable {
        public var files = 0
        public var bytes = 0
    }

    /// Trim the cache: leftover temporary files, entries unused for a month, the oldest past
    /// the size budget. The core reports no counts.
    public static func pruneCache(_ paths: Paths) async -> Pruned {
        try? await AppState.current?.run("prune_image_cache")
        return Pruned()
    }
}
