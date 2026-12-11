// PatinaCore on the Rust core: the command wrappers reach the core through the bridge, and
// the app's types read the core's JSON. A process runs one core, so these tests share it.

import Foundation
import PlexKit
import SeerrKit
import Testing

@testable import PatinaCore

/// One core per process, so the tests that use it share one environment.
@MainActor
enum Shared {
    static let dir: URL = {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("patina-core-\(UUID().uuidString)")
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }()

    static let app = AppState(
        sink: NullSink(),
        environment: AppEnvironment(
            paths: .under(dir), secrets: MemorySecretStore(), platform: "iOS", platformVersion: "18.0",
            device: "iPhone", deviceName: "Test iPhone"))
}

@Suite(.serialized)
@MainActor
struct BridgeTests {
    @Test func settingsRoundTripThroughTheCore() throws {
        let app = Shared.app
        try Commands.setUiSettings(app, ui: ["accent": "amber"])
        #expect(Commands.settings(app).ui.accent == "amber")
        try Commands.setPlayerSettings(app, player: ["continuous": false])
        #expect(Commands.settings(app).player.continuous == false)
    }

    @Test func snapshotDecodes() {
        let s = Commands.snapshot(Shared.app)
        #expect(s.sections.isEmpty)
    }

    @Test func emptyAnswersDecode() {
        let app = Shared.app
        #expect(Commands.playbackState(app) == nil)
        #expect(Commands.playbackFailure(app) == nil)
        #expect(Commands.undoLast(app) == nil)
        #expect(Commands.seerrConfig(app) == nil)
        #expect(Commands.downloads(app).isEmpty)
    }

    @Test func unknownCommandsFail() async {
        await #expect(throws: (any Error).self) {
            try await Shared.app.run("no_such_command")
        }
    }
}

struct DecodingTests {
    @Test func seerrDetailsReadTheFlattenedTitle() throws {
        let json = """
            {"mediaType":"tv","tmdbId":1399,"title":"Show","year":2011,"overview":"","status4k":"partial",
             "tagline":"t","genres":["Drama"],"runtime":55,"tvdbId":121361,
             "seasons":[{"number":1,"name":"Season 1","episodes":10,"requested4k":"pending"}],"requests":[]}
            """
        let d = try JSONDecoder().decode(SeerrDetails.self, from: Data(json.utf8))
        #expect(d.title == "Show")
        #expect(d.status4k == .partial)
        #expect(d.mediaType == .tv)
        #expect(d.seasons.first?.requested4k == .pending)
    }

    @Test func rootFoldersTakeFloatFreeSpace() throws {
        let json = """
            {"id":1,"name":"Sonarr","isDefault":true,"profiles":[{"id":4,"name":"HD"}],
             "rootFolders":[{"path":"/tv","freeSpace":1.5e12}]}
            """
        let s = try JSONDecoder().decode(Seerr.RequestOptionServer.self, from: Data(json.utf8))
        #expect(s.rootFolders.first?.freeSpace == 1_500_000_000_000)
    }

    @Test func newRequestsEncodeTheCoreKeys() throws {
        let r = Seerr.NewRequest(mediaType: .movie, tmdbId: 7, is4k: true)
        let v = try JSONValue.parse(JSONEncoder().encode(r))
        #expect(v["is4k"] == true)
        #expect(v["tmdbId"] == 7)
        #expect(v["mediaType"] == "movie")
    }
}
