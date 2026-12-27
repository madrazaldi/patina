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

    @Test func sharedSettingsRoundTrip() throws {
        let app = Shared.app
        let fields = Commands.form(app).flatMap(\.fields)
        #expect(fields.contains { $0.key == "downloads.wifi_only" && $0.control == .toggle })
        // What has no meaning with the app's own engine is not offered.
        #expect(!fields.contains { $0.key == "player.integrated" || $0.key == "app.credentials" })
        try Commands.setForm(app, key: "player.up_next_seconds", value: 15)
        try Commands.setForm(app, key: "app.reduce_motion", value: "on")
        #expect(Commands.form(app).flatMap(\.fields).first { $0.key == "player.up_next_seconds" }?.text == "15")
        #expect(Commands.settings(app).reduceMotion == "on")
        #expect(throws: (any Error).self) { try Commands.setForm(app, key: "auth.token", value: "x") }
    }

    @Test func screensOpenWithoutAServer() async throws {
        let app = Shared.app
        let menu = Commands.screenMenu(app)
        #expect(menu.setup)
        #expect(menu.entries.contains { $0.id == "tonight" })
        for id in ["storage", "sync", "hidden", "diagnostics", "setup", "playing"] {
            let screen = try await Commands.screen(app, id: id)
            #expect(!screen.title.isEmpty, "\(id)")
        }
        // Those about a server say so.
        await #expect(throws: (any Error).self) { try await Commands.screen(app, id: "stats") }
    }

    // MARK: The player's shim, line by line

    /// The core's `loadfile` for a film in two files of a minute each.
    private func twoParts(start: Double) -> String {
        let hint = JSONValue.object([
            "title": "Film", "durationMs": 120_000,
            "externalSubtitles": [["url": "http://s/1.srt", "language": "eng", "files": ["http://s/1.srt", "http://s/2.srt"]]],
            "parts": [["url": "http://s/a.mkv", "durationMs": 60_000], ["url": "http://s/b.mkv", "durationMs": 60_000]],
        ]).serialized()
        let options = "start=\(start),x-patina-item=%\(hint.utf8.count)%\(hint)"
        return JSONValue.object(["command": ["loadfile", "http://s/a.mkv", "replace", -1, .string(options)], "request_id": 1]).serialized()
    }

    @Test func aFilmInTwoFilesPlaysAsOne() async throws {
        let engine = FakeEngine()
        let shim = Player.Shim(app: Shared.app, engine: engine)
        var lines: [JSONValue] = []
        shim.onWrite = { lines.append($0) }
        shim.open(900)
        shim.receive(900, #"{"command":["observe_property",1,"time-pos"],"request_id":1}"#)
        shim.receive(900, #"{"command":["observe_property",2,"duration"],"request_id":1}"#)
        shim.receive(900, twoParts(start: 70))
        try await engine.waitForLoads(1)
        // Ten seconds into the second file.
        #expect(engine.loads[0].url.lastPathComponent == "b.mkv")
        #expect(engine.loads[0].startSeconds == 10)
        #expect(engine.loads[0].externalSubtitles.first?.url.lastPathComponent == "2.srt")
        #expect(engine.loads[0].timeline == EngineTimeline(offsetSeconds: 60, totalSeconds: 120))
        engine.opened()
        engine.at(12)
        #expect(lines.last { $0["name"] == "duration" }?["data"] == 120)
        #expect(lines.last { $0["name"] == "time-pos" }?["data"] == 72)

        // Back into the first file, keeping the tracks picked there.
        shim.receive(900, #"{"command":["set_property","aid",2],"request_id":2}"#)
        engine.onEvent?(.audioTrack(2))
        shim.receive(900, #"{"command":["seek",30,"absolute"],"request_id":3}"#)
        try await engine.waitForLoads(2)
        #expect(engine.loads[1].url.lastPathComponent == "a.mkv")
        #expect(engine.loads[1].startSeconds == 30)
        #expect(engine.loads[1].audioStreamIndex == 2)
        engine.opened()

        // The end of the first file is not the end of the film.
        let before = lines.filter { $0["event"] == "file-loaded" || $0["event"] == "end-file" }.count
        engine.onEvent?(.ended)
        try await engine.waitForLoads(3)
        #expect(engine.loads[2].url.lastPathComponent == "b.mkv")
        engine.opened()
        #expect(lines.filter { $0["event"] == "file-loaded" || $0["event"] == "end-file" }.count == before)
        engine.onEvent?(.ended)
        #expect(lines.contains { $0["event"] == "end-file" && $0["reason"] == "eof" })
        shim.onWrite = nil
    }

    @Test func subtitleStyleReachesTheEngine() {
        let engine = FakeEngine()
        let shim = Player.Shim(app: Shared.app, engine: engine)
        shim.open(901)
        shim.receive(901, #"{"command":["set_property","sub-delay",0.5],"request_id":1}"#)
        shim.receive(901, ##"{"command":["set_property","sub-color","#FFFF66"],"request_id":2}"##)
        shim.receive(901, #"{"command":["set_property","sub-border-style","background-box"],"request_id":3}"#)
        #expect(engine.look.delaySeconds == 0.5)
        #expect(engine.look.color == "#FFFF66")
        #expect(engine.look.box == true)
    }

    // MARK: Against the mock server (tools/mock_pms.py), when PATINA_MOCK names it

    /// Signs in, reads every screen, and plays a film in two files through the real core. One
    /// test, because a process has one core and the steps build on each other.
    @Test(.enabled(if: ProcessInfo.processInfo.environment["PATINA_MOCK"] != nil), .timeLimit(.minutes(2)))
    func signsInBrowsesAndPlays() async throws {
        let app = Shared.app
        let engine = FakeEngine()
        Player.attach(app, engine)
        defer { app.shim = nil }
        await PatinaCore.Session.restore(app)
        try await Commands.signInManual(app, url: ProcessInfo.processInfo.environment["PATINA_MOCK"]!, token: "x")
        #expect(!Commands.snapshot(app).sections.isEmpty)

        #expect(try await !Commands.homeHubs(app).isEmpty)
        // The calendar and the watchlist need plex.tv, which this sign-in leaves out.
        for entry in Commands.screenMenu(app).entries where !["calendar", "watchlist"].contains(entry.id) {
            let screen = try await Commands.screen(app, id: entry.id)
            #expect(!screen.sections.isEmpty, "\(entry.id)")
        }
        let film = try #require(try await Commands.metadata(app, ratingKey: "109"))
        let actions = Commands.itemActions(app, item: film)
        #expect(actions.contains { $0.id.hasPrefix("play-best:") })
        let versions = try #require(actions.first { $0.id.hasPrefix("open:versions") })
        let opened = try await Commands.screenAct(app, id: versions.id)
        let choices = try await Commands.screen(app, id: try #require(opened.screen))
        #expect(!choices.sections.isEmpty)

        Commands.play(app, request: Player.PlayRequest(item: film, resume: false))
        try await engine.waitForLoads(1)
        #expect(engine.loads[0].timeline != nil)
        #expect(engine.loads[0].httpHeaders.keys.contains { $0.caseInsensitiveCompare("X-Plex-Token") == .orderedSame })
        engine.opened()
        engine.at(3)
        try await until { Commands.playbackState(app) != nil }
        Commands.tune(app, command: .speed(1.5))
        try await until { engine.rate == 1.5 }
        engine.onEvent?(.ended)
        try await engine.waitForLoads(2)
        #expect(engine.loads[1].url != engine.loads[0].url)
        engine.opened()
        engine.at(2)
        Commands.control(app, command: .stop)
        try await until { Commands.snapshot(app).nowPlaying == nil }
    }
}

/// Wait up to ten seconds for something the core does in the background.
@MainActor
private func until(_ condition: () -> Bool) async throws {
    for _ in 0..<200 where !condition() {
        try await Task.sleep(for: .milliseconds(50))
    }
    #expect(condition())
}

/// An engine that opens whatever it is given, and reports what the test tells it to.
@MainActor
final class FakeEngine: PlaybackEngine {
    var onEvent: ((EngineEvent) -> Void)?
    var onRemoteCommand: ((RemoteCommand) -> Void)?
    var loads: [EngineLoad] = []
    var look = SubtitleLook()
    var rate = 1.0
    var positionSeconds = 0.0
    var durationSeconds: Double? = 60
    var isPaused = false
    var maxRate = 2.0

    func waitForLoads(_ n: Int) async throws {
        try await until { loads.count >= n }
    }

    /// The last load is open.
    func opened() {
        positionSeconds = loads.last?.startSeconds ?? 0
        let tracks = [
            EngineTrack(id: 1, kind: .audio, title: "English", language: "eng"),
            EngineTrack(id: 2, kind: .audio, title: "French", language: "fra"),
        ]
        onEvent?(.loaded(durationSeconds: durationSeconds, tracks: tracks, chapters: []))
        onEvent?(.audioTrack(loads.last?.audioStreamIndex ?? 1))
    }

    func at(_ seconds: Double) {
        positionSeconds = seconds
        onEvent?(.time(positionSeconds: seconds))
    }

    func load(_ request: EngineLoad) async throws { loads.append(request) }
    func play() { isPaused = false }
    func pause() { isPaused = true }
    func seek(toSeconds: Double) async { at(toSeconds) }
    func setRate(_ rate: Double) { self.rate = rate }
    func setVolume(_ volume: Double) {}
    func setMuted(_ muted: Bool) {}
    func selectAudio(streamIndex: Int) async {}
    func selectSubtitle(_ subtitle: EngineSubtitle?) {}
    func setSubtitleLook(_ look: SubtitleLook) { self.look = look }
    func stop() {}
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
