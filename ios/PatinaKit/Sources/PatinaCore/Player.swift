// The player: what the app asks of it (`PlayRequest`, `Control`, `QueueCommand`) and the shim
// that lets the Rust core's player drive the app's `PlaybackEngine`.
//
// The core's player (crates/core/src/player) was written for mpv: it keeps the play queue as
// mpv's playlist, sends mpv's JSON IPC commands and follows mpv's events and properties. On iOS
// it opens a connection to the app instead of an mpv process (`CoreHost.engineOpen`), and the
// `Shim` below answers it like mpv would: it keeps the playlist, plays one entry at a time on
// the engine, and turns the engine's events into mpv's (`start-file`, `file-loaded`, `end-file`,
// `property-change`). Track ids follow mpv's (1, 2, ... per type), mapped to the container
// stream indexes the engine uses. What mpv learns from the file but the engine needs before
// opening it (the lock screen card, sidecar subtitles, whether it is music) comes with each
// `loadfile` as the core's `x-patina-item` option.

import Foundation
import PlexKit

nonisolated private let log = logger("player")

public enum Player {
    /// What to play.
    public nonisolated struct PlayRequest: Sendable, Equatable, Encodable {
        public var item: Metadata
        /// Explicit bulk selection; disables automatic episode expansion.
        public var selection: [Metadata]
        /// Resume from the saved position (otherwise start from the beginning).
        public var resume: Bool
        public var shuffle: Bool
        /// Which version (media) of the starting item to play; `nil` lets the playback preferences pick.
        public var mediaIndex: Int?
        /// Play the item's radio station instead of the item (music).
        public var radio: Bool
        /// A tuned Live TV session (`Commands.livetvWatch` plays those).
        public var live: Bool
        /// Quality preset id or label for this playback; the settings' otherwise.
        public var quality: String?

        public init(
            item: Metadata = Metadata(), selection: [Metadata] = [], resume: Bool = true, shuffle: Bool = false,
            mediaIndex: Int? = nil, radio: Bool = false, live: Bool = false, quality: String? = nil
        ) {
            self.item = item
            self.selection = selection
            self.resume = resume
            self.shuffle = shuffle
            self.mediaIndex = mediaIndex
            self.radio = radio
            self.live = live
            self.quality = quality
        }

        private enum Keys: String, CodingKey {
            case item, selection, resume, shuffle, mediaIndex, radio, quality
        }

        public func encode(to encoder: any Encoder) throws {
            var c = encoder.container(keyedBy: Keys.self)
            try c.encode(item, forKey: .item)
            try c.encode(selection, forKey: .selection)
            try c.encode(resume, forKey: .resume)
            try c.encode(shuffle, forKey: .shuffle)
            try c.encodeIfPresent(mediaIndex.map { max($0, 0) }, forKey: .mediaIndex)
            try c.encode(radio, forKey: .radio)
            try c.encodeIfPresent(quality, forKey: .quality)
        }
    }

    /// Remote-control commands for the running player.
    public nonisolated enum Control: Sendable, Equatable, Encodable {
        case togglePause
        case play
        case pause
        case next
        case previous
        case stop
        case seekRelative(seconds: Double)
        case seekTo(seconds: Double)

        private enum Keys: String, CodingKey {
            case kind, seconds
        }

        /// The Rust shape: `{"kind": "seekTo", "seconds": 12}`.
        public func encode(to encoder: any Encoder) throws {
            var c = encoder.container(keyedBy: Keys.self)
            switch self {
            case .togglePause: try c.encode("togglePause", forKey: .kind)
            case .play: try c.encode("play", forKey: .kind)
            case .pause: try c.encode("pause", forKey: .kind)
            case .next: try c.encode("next", forKey: .kind)
            case .previous: try c.encode("previous", forKey: .kind)
            case .stop: try c.encode("stop", forKey: .kind)
            case .seekRelative(let s):
                try c.encode("seekRelative", forKey: .kind)
                try c.encode(s, forKey: .seconds)
            case .seekTo(let s):
                try c.encode("seekTo", forKey: .kind)
                try c.encode(s, forKey: .seconds)
            }
        }
    }

    /// Edits to the running queue. Entries are addressed by the `uid` sent in `QueueView`.
    public nonisolated enum QueueCommand: Sendable, Equatable, Encodable {
        /// Queue an item (or every item of a container) next or at the end.
        case add(item: Metadata, next: Bool)
        case remove(uid: Int)
        /// Move an entry before another one, or to the end.
        case move(uid: Int, before: Int?)
        case jump(uid: Int)
        /// Shuffle what comes after the current item, or restore its order.
        case shuffle(on: Bool)
        /// Quit when the current item ends instead of moving on.
        case stopAfter(on: Bool)

        private enum Keys: String, CodingKey {
            case kind, item, next, uid, before, on
        }

        public func encode(to encoder: any Encoder) throws {
            var c = encoder.container(keyedBy: Keys.self)
            switch self {
            case .add(let item, let next):
                try c.encode("add", forKey: .kind)
                try c.encode(item, forKey: .item)
                try c.encode(next, forKey: .next)
            case .remove(let uid):
                try c.encode("remove", forKey: .kind)
                try c.encode(uid, forKey: .uid)
            case .move(let uid, let before):
                try c.encode("move", forKey: .kind)
                try c.encode(uid, forKey: .uid)
                try c.encodeIfPresent(before, forKey: .before)
            case .jump(let uid):
                try c.encode("jump", forKey: .kind)
                try c.encode(uid, forKey: .uid)
            case .shuffle(let on):
                try c.encode("shuffle", forKey: .kind)
                try c.encode(on, forKey: .on)
            case .stopAfter(let on):
                try c.encode("stopAfter", forKey: .kind)
                try c.encode(on, forKey: .on)
            }
        }
    }

    /// A track picked in the player's screen.
    public nonisolated enum TrackChoice: Sendable, Equatable {
        case audio(Int)
        case subtitle(EngineSubtitle?)
    }

    /// Play through `engine`: the core's player drives it from now on.
    public static func attach(_ app: AppState, _ engine: any PlaybackEngine) {
        app.shim = Shim(app: app, engine: engine)
    }

    /// Switch a track of what is playing; the core hears of it as mpv's `aid`/`sid` and saves
    /// the choice to Plex.
    static func selectTrack(_ app: AppState, _ choice: TrackChoice) {
        app.shim?.select(choice)
    }

    /// The `control` command a lock screen or headphone command stands for.
    nonisolated static func remoteControl(_ c: RemoteCommand) -> Control {
        switch c {
        case .play: .play
        case .pause: .pause
        case .togglePause: .togglePause
        case .next: .next
        case .previous: .previous
        case .stop: .stop
        case .seek(let to): .seekTo(seconds: to)
        case .skip(let by): .seekRelative(seconds: by)
        }
    }

    /// What the core says about an item, beyond its URL (`x-patina-item`).
    nonisolated struct Hint: Decodable, Sendable {
        nonisolated struct Sidecar: Decodable, Sendable {
            var url: String
            var title: String?
            var language: String?
            var forced: Bool?
            var hearingImpaired: Bool?
            var format: String?
            /// For a film in several files: this subtitle's file for each of them.
            var files: [String]?
        }

        /// One file of a film that comes in several.
        nonisolated struct Part: Decodable, Sendable {
            var url: String
            var durationMs: Int
        }

        var title: String?
        var subtitle: String?
        var artwork: String?
        var durationMs: Int?
        var audioOnly: Bool?
        var live: Bool?
        var externalSubtitles: [Sidecar]?
        var parts: [Part]?
    }

    /// One entry of the core's playlist.
    struct Entry {
        var id: Int
        var url: String
        var title: String?
        var start: Double?
        var hint: Hint?

        var sidecars: [Hint.Sidecar] { hint?.externalSubtitles ?? [] }
        /// The files played as one, when there are several.
        var parts: [Hint.Part] {
            guard let parts = hint?.parts, parts.count > 1 else { return [] }
            return parts
        }

        /// Where part `index` starts on the item's timeline, in seconds.
        func offset(of index: Int) -> Double {
            parts.prefix(index).reduce(0) { $0 + Double($1.durationMs) / 1000 }
        }

        /// The part that holds `seconds`, and the position inside it.
        func locate(_ seconds: Double) -> (part: Int, seconds: Double) {
            guard !parts.isEmpty else { return (0, seconds) }
            let part = parts.indices.last { offset(of: $0) <= seconds } ?? 0
            return (part, max(0, seconds - offset(of: part)))
        }

        /// The length of all parts together, in seconds; `nil` for a single file.
        var total: Double? { parts.isEmpty ? nil : offset(of: parts.count) }
    }

    /// Answers the core's player like mpv, on the app's engine.
    final class Shim {
        private weak var app: AppState?
        let engine: any PlaybackEngine
        /// The core's connection; requests on any other are stale.
        private var conn: UInt64?
        private var headers: [String: String] = [:]
        /// Observed properties: name to the core's id.
        private var observed: [String: Int] = [:]
        /// Every property's value now, and what the core was last told.
        private var props: [String: JSONValue] = [:]
        private var told: [String: JSONValue] = [:]
        private var playlist: [Entry] = []
        private var nextEntry = 1
        private var pos = -1
        /// An entry is open (or opening) in the engine.
        private var playing = false
        private var loadTask: Task<Void, Never>?
        private var loadGeneration = 0
        private var tracks: [EngineTrack] = []
        private var chapters: [EngineChapter] = []
        /// The file of the open entry the engine has, for a film in several.
        private var part = 0
        /// The next `loaded` is another part of the same entry, not a new one.
        private var changingPart = false
        /// What the subtitle properties (`sub-*`) add up to.
        private var look = SubtitleLook()
        /// Every line sent to the core (tests).
        var onWrite: ((JSONValue) -> Void)?
        /// Events raised while a request is handled go out after its reply, like mpv's.
        private var handling = false
        private var held: [JSONValue] = []

        init(app: AppState, engine: any PlaybackEngine) {
            self.app = app
            self.engine = engine
            resetProps()
            engine.onEvent = { [weak self] event in self?.onEngine(event) }
            engine.onRemoteCommand = { [weak app] command in
                guard let app else { return }
                Commands.control(app, command: Player.remoteControl(command))
            }
        }

        private func resetProps() {
            props = [
                "playlist-pos": -1, "playlist-count": 0, "idle-active": true, "eof-reached": false,
                "pause": false, "time-pos": nil, "duration": nil, "aid": false, "sid": false,
                "volume": props["volume"] ?? 100, "mute": props["mute"] ?? false, "speed": 1,
                "loop-file": "no", "loop-playlist": "no", "keep-open": "no", "chapter-list": [], "chapter": nil,
                "paused-for-cache": false, "cache-buffering-state": nil, "demuxer-cache-duration": nil,
                "hwdec-current": nil, "frame-drop-count": 0, "decoder-frame-drop-count": 0,
                "sub-delay": 0, "audio-delay": 0, "sub-scale": 1,
            ]
            look = SubtitleLook()
            told = [:]
            observed = [:]
        }

        // MARK: The connection

        /// The core opened a connection: a new playback.
        func open(_ id: UInt64) {
            if let old = conn, old != id { close(notify: true) }
            conn = id
            headers = [:]
            playlist = []
            pos = -1
            resetProps()
        }

        /// End the connection: stop the engine and tell the core it is gone.
        private func close(notify: Bool) {
            stopEngine()
            if notify, let id = conn { app?.engineClose(id) }
            conn = nil
            playlist = []
            pos = -1
        }

        private func write(_ value: JSONValue) {
            guard let id = conn else { return }
            onWrite?(value)
            app?.engineReceive(id, value.serialized())
        }

        private func event(_ value: JSONValue) {
            if handling { held.append(value) } else { write(value) }
        }

        /// A request from the core.
        func receive(_ id: UInt64, _ line: String) {
            guard id == conn else { return }
            guard let request = try? JSONDecoder().decode(JSONValue.self, from: Data(line.utf8)),
                let args = request["command"]?.arrayValue
            else { return }
            let requestId = request["request_id"] ?? .null
            handling = true
            let result: Result<JSONValue, ShimError>
            do {
                result = .success(try run(args))
            } catch let e as ShimError {
                result = .failure(e)
            } catch {
                result = .failure(ShimError(errorText(error)))
            }
            handling = false
            switch result {
            case .success(let data): write(["request_id": requestId, "error": "success", "data": data])
            case .failure(let e): write(["request_id": requestId, "error": .string(e.text)])
            }
            let events = held
            held = []
            events.forEach(write)
            if args.first?.stringValue == "quit" { close(notify: true) }
        }

        nonisolated struct ShimError: Error {
            var text: String
            init(_ text: String) { self.text = text }
        }

        private func run(_ args: [JSONValue]) throws -> JSONValue {
            let name = args.first?.stringValue ?? ""
            func arg(_ i: Int) -> JSONValue { i < args.count ? args[i] : .null }
            switch name {
            case "observe_property":
                guard let id = arg(1).intValue, let prop = arg(2).stringValue else { throw ShimError("invalid parameter") }
                observed[prop] = id
                told[prop] = nil
                tell(prop)
                return .null
            case "get_property":
                return try get(arg(1).stringValue ?? "")
            case "set_property":
                try set(arg(1).stringValue ?? "", arg(2))
                return .null
            case "loadfile":
                return try loadfile(arg(1).stringValue ?? "", arg(2).stringValue ?? "replace", arg(3).intValue, arg(4).stringValue ?? "")
            case "playlist-move":
                guard let from = arg(1).intValue, let to = arg(2).intValue else { throw ShimError("invalid parameter") }
                try move(from, to)
                return .null
            case "playlist-remove":
                guard let index = arg(1).intValue else { throw ShimError("invalid parameter") }
                try remove(index)
                return .null
            case "playlist-next":
                if pos + 1 < playlist.count {
                    play(pos + 1)
                } else if arg(1).stringValue == "force" {
                    finishPlaylist()
                } else {
                    throw ShimError("error running command")
                }
                return .null
            case "playlist-prev":
                guard pos > 0 else { throw ShimError("error running command") }
                play(pos - 1)
                return .null
            case "cycle":
                if arg(1).stringValue == "pause" { setPaused(!(props["pause"]?.boolValue ?? false)) }
                return .null
            case "seek":
                guard let amount = arg(1).doubleValue else { throw ShimError("invalid parameter") }
                seek(amount, relative: arg(2).stringValue != "absolute")
                return .null
            case "sub-add":
                try subAdd(arg(1).stringValue ?? "", flags: arg(2).stringValue ?? "select")
                return .null
            case "quit":
                stopEngine()
                return .null
            case "keybind", "show-text", "script-message", "stop":
                if name == "stop" { finishPlaylist() }
                return .null
            default:
                throw ShimError("unsupported command \(name)")
            }
        }

        // MARK: Properties

        /// Tell the core about a property if it observes it and the value changed.
        private func tell(_ prop: String) {
            guard let id = observed[prop] else { return }
            let value = props[prop] ?? .null
            if let last = told[prop], last == value { return }
            told[prop] = value
            event(["event": "property-change", "id": .number(Double(id)), "name": .string(prop), "data": value])
        }

        private func update(_ prop: String, _ value: JSONValue) {
            props[prop] = value
            tell(prop)
            // Which track is selected is part of the list.
            if prop == "aid" || prop == "sid" { update("track-list", trackList()) }
        }

        private func get(_ prop: String) throws -> JSONValue {
            if prop == "track-list" { return trackList() }
            if prop.hasPrefix("playlist/") {
                let parts = prop.split(separator: "/")
                guard parts.count == 3, let i = Int(parts[1]), playlist.indices.contains(i) else {
                    throw ShimError("property unavailable")
                }
                switch parts[2] {
                case "id": return .number(Double(playlist[i].id))
                case "filename": return .string(playlist[i].url)
                case "title": return JSONValue(playlist[i].title)
                default: throw ShimError("property unavailable")
                }
            }
            if prop == "time-pos", playing { return .number(position) }
            guard let value = props[prop] else { throw ShimError("property unavailable") }
            return value
        }

        private func set(_ prop: String, _ value: JSONValue) throws {
            switch prop {
            case "http-header-fields":
                headers = [:]
                for line in value.arrayValue ?? [] {
                    guard let text = line.stringValue, let colon = text.firstIndex(of: ":") else { continue }
                    let key = text[..<colon].trimmingCharacters(in: .whitespaces)
                    let v = text[text.index(after: colon)...].trimmingCharacters(in: .whitespaces)
                    headers[key] = v
                }
            case "playlist-pos":
                guard let i = value.intValue else { throw ShimError("invalid parameter") }
                if i < 0 { finishPlaylist() } else if playlist.indices.contains(i) { play(i) } else { throw ShimError("invalid parameter") }
            case "pause":
                setPaused(value.boolValue ?? false)
            case "volume":
                let v = min(max(value.doubleValue ?? 100, 0), 130)
                engine.setVolume(min(v, 100) / 100)
                update("volume", .number(v))
            case "mute":
                let on = value.boolValue ?? (value.stringValue == "yes")
                engine.setMuted(on)
                update("mute", .bool(on))
            case "speed":
                let rate = min(max(value.doubleValue ?? 1, 0.25), 4)
                engine.setRate(rate)
                update("speed", .number(rate))
            case "aid":
                if let id = value.intValue, let index = audioIndex(ofTrack: id) {
                    Task { await engine.selectAudio(streamIndex: index) }
                }
            case "sid":
                if let id = value.intValue, let sub = subtitle(ofTrack: id) {
                    engine.selectSubtitle(sub)
                    update("sid", .number(Double(id)))
                } else {
                    engine.selectSubtitle(nil)
                    update("sid", false)
                }
            case "sub-delay", "sub-scale", "sub-pos", "sub-color", "sub-font", "sub-border-style":
                styleSubtitles(prop, value)
                update(prop, value)
            case "audio-delay":
                // The engine keeps sound and picture on one clock.
                throw ShimError("property unavailable")
            default:
                // keep-open, loop-file, loop-playlist, media-controls, ...: kept and read back.
                props[prop] = value
            }
        }

        private func setPaused(_ paused: Bool) {
            if paused { engine.pause() } else { engine.play() }
            update("pause", .bool(paused))
        }

        /// The open entry.
        private var entry: Entry? { playlist.indices.contains(pos) ? playlist[pos] : nil }

        /// The playhead on the item's timeline.
        private var position: Double { (entry?.offset(of: part) ?? 0) + engine.positionSeconds }

        private func seek(_ amount: Double, relative: Bool) {
            guard playing, let entry else { return }
            var target = relative ? position + amount : amount
            if let d = entry.total ?? engine.durationSeconds, d > 0 { target = min(target, d) }
            let to = entry.locate(max(target, 0))
            if to.part != part {
                openPart(to.part, at: to.seconds)
            } else {
                Task { await engine.seek(toSeconds: to.seconds) }
            }
        }

        private func styleSubtitles(_ prop: String, _ value: JSONValue) {
            switch prop {
            case "sub-delay": look.delaySeconds = value.doubleValue ?? 0
            case "sub-scale": look.scale = value.doubleValue ?? 1
            case "sub-pos": look.position = value.doubleValue ?? 100
            case "sub-color": look.color = value.stringValue
            case "sub-font": look.font = value.stringValue.flatMap { $0 == "sans-serif" ? nil : $0 }
            default: look.box = value.stringValue.map { $0 != "outline-and-shadow" }
            }
            engine.setSubtitleLook(look)
        }

        // MARK: Tracks

        private var audioTracks: [EngineTrack] { tracks.filter { $0.kind == .audio && !$0.isExternal } }
        private var subtitleTracks: [EngineTrack] { tracks.filter { $0.kind == .subtitle && !$0.isExternal } }
        private var sidecars: [Hint.Sidecar] { playlist.indices.contains(pos) ? playlist[pos].sidecars : [] }

        /// mpv's track list: audio, then embedded subtitles, then sidecars; ids count per type from 1.
        private func trackList() -> JSONValue {
            var list: [JSONValue] = []
            let audio = props["aid"]?.intValue
            for (i, t) in audioTracks.enumerated() {
                list.append(track(t, type: "audio", id: i + 1, selected: audio == i + 1))
            }
            let sub = props["sid"]?.intValue
            for (i, t) in subtitleTracks.enumerated() {
                list.append(track(t, type: "sub", id: i + 1, selected: sub == i + 1))
            }
            let base = subtitleTracks.count
            for (i, s) in sidecars.enumerated() {
                let id = base + i + 1
                list.append([
                    "type": "sub", "id": .number(Double(id)), "external": true, "external-filename": .string(s.url),
                    "title": JSONValue(s.title), "lang": JSONValue(s.language), "forced": .bool(s.forced ?? false),
                    "codec": JSONValue(s.format), "selected": .bool(sub == id),
                ])
            }
            return .array(list)
        }

        private func track(_ t: EngineTrack, type: String, id: Int, selected: Bool) -> JSONValue {
            [
                "type": .string(type), "id": .number(Double(id)), "ff-index": .number(Double(t.id)), "external": false,
                "title": .string(t.title), "lang": JSONValue(t.language), "codec": JSONValue(t.codec),
                "default": .bool(t.isDefault), "forced": .bool(t.isForced), "selected": .bool(selected),
                "demux-channel-count": JSONValue(t.channels),
            ]
        }

        private func audioIndex(ofTrack id: Int) -> Int? {
            let list = audioTracks
            return list.indices.contains(id - 1) ? list[id - 1].id : nil
        }

        private func subtitle(ofTrack id: Int) -> EngineSubtitle? {
            let embedded = subtitleTracks
            if embedded.indices.contains(id - 1) { return .stream(embedded[id - 1].id) }
            let i = id - 1 - embedded.count
            return sidecars.indices.contains(i) ? .external(i) : nil
        }

        private func audioTrackId(_ streamIndex: Int?) -> JSONValue {
            guard let streamIndex, let i = audioTracks.firstIndex(where: { $0.id == streamIndex }) else { return false }
            return .number(Double(i + 1))
        }

        private func subtitleTrackId(_ sub: EngineSubtitle?) -> JSONValue {
            switch sub {
            case .stream(let index)?:
                guard let i = subtitleTracks.firstIndex(where: { $0.id == index }) else { return false }
                return .number(Double(i + 1))
            case .external(let i)?:
                return sidecars.indices.contains(i) ? .number(Double(subtitleTracks.count + i + 1)) : false
            case nil:
                return false
            }
        }

        /// The screen picked a track.
        func select(_ choice: TrackChoice) {
            guard playing else { return }
            switch choice {
            case .audio(let index):
                Task { await engine.selectAudio(streamIndex: index) }
            case .subtitle(let sub):
                engine.selectSubtitle(sub)
                update("sid", subtitleTrackId(sub))
            }
        }

        private func subAdd(_ url: String, flags: String) throws {
            guard let i = sidecars.firstIndex(where: { $0.url == url }) else {
                throw ShimError("unsupported subtitle")
            }
            if flags == "select" {
                engine.selectSubtitle(.external(i))
                update("sid", .number(Double(subtitleTracks.count + i + 1)))
            }
        }

        // MARK: The playlist

        private func loadfile(_ url: String, _ mode: String, _ index: Int?, _ optionText: String) throws -> JSONValue {
            let options = Shim.options(optionText)
            var entry = Entry(id: nextEntry, url: url)
            nextEntry += 1
            entry.title = options["force-media-title"]
            entry.start = options["start"].flatMap(Double.init)
            if let hint = options["x-patina-item"] {
                entry.hint = try? JSONDecoder().decode(Hint.self, from: Data(hint.utf8))
            }
            switch mode {
            case "insert-at" where index.map({ $0 >= 0 && $0 < playlist.count }) ?? false:
                let i = index!
                playlist.insert(entry, at: i)
                if pos >= i { pos += 1 }
                update("playlist-pos", .number(Double(pos)))
            case "replace":
                playlist = [entry]
                play(0)
            default:
                playlist.append(entry)
                if mode == "append-play", !playing { play(playlist.count - 1) }
            }
            update("playlist-count", .number(Double(playlist.count)))
            engine.setRemoteQueue(hasPrevious: pos > 0, hasNext: pos >= 0 && pos + 1 < playlist.count)
            return ["playlist_entry_id": .number(Double(entry.id))]
        }

        private func move(_ from: Int, _ to: Int) throws {
            guard playlist.indices.contains(from), to >= 0, to <= playlist.count else { throw ShimError("invalid parameter") }
            let current = playlist.indices.contains(pos) ? playlist[pos].id : nil
            let entry = playlist.remove(at: from)
            playlist.insert(entry, at: to > from ? to - 1 : to)
            if let current, let now = playlist.firstIndex(where: { $0.id == current }) {
                pos = now
                update("playlist-pos", .number(Double(pos)))
            }
            engine.setRemoteQueue(hasPrevious: pos > 0, hasNext: pos >= 0 && pos + 1 < playlist.count)
        }

        private func remove(_ index: Int) throws {
            guard playlist.indices.contains(index) else { throw ShimError("invalid parameter") }
            if index == pos {
                endCurrent(reason: "stop")
                playlist.remove(at: index)
                update("playlist-count", .number(Double(playlist.count)))
                if index < playlist.count { play(index) } else { finishPlaylist() }
                return
            }
            playlist.remove(at: index)
            if index < pos {
                pos -= 1
                update("playlist-pos", .number(Double(pos)))
            }
            update("playlist-count", .number(Double(playlist.count)))
            engine.setRemoteQueue(hasPrevious: pos > 0, hasNext: pos >= 0 && pos + 1 < playlist.count)
        }

        /// `k=%len%value,k2=v2`: mpv's option list, `%len%` counting UTF-8 bytes.
        nonisolated static func options(_ text: String) -> [String: String] {
            var out: [String: String] = [:]
            let bytes = Array(text.utf8)
            var i = 0
            while i < bytes.count {
                var keyEnd = i
                while keyEnd < bytes.count, bytes[keyEnd] != UInt8(ascii: "=") { keyEnd += 1 }
                let key = String(decoding: bytes[i..<keyEnd], as: UTF8.self)
                var j = keyEnd + 1
                var value = ""
                if j < bytes.count, bytes[j] == UInt8(ascii: "%") {
                    var lenEnd = j + 1
                    while lenEnd < bytes.count, bytes[lenEnd] != UInt8(ascii: "%") { lenEnd += 1 }
                    let len = Int(String(decoding: bytes[(j + 1)..<min(lenEnd, bytes.count)], as: UTF8.self)) ?? 0
                    let start = min(lenEnd + 1, bytes.count)
                    let end = min(start + len, bytes.count)
                    value = String(decoding: bytes[start..<end], as: UTF8.self)
                    j = end
                } else {
                    var end = j
                    while end < bytes.count, bytes[end] != UInt8(ascii: ",") { end += 1 }
                    value = String(decoding: bytes[min(j, bytes.count)..<end], as: UTF8.self)
                    j = end
                }
                if !key.isEmpty { out[key] = value }
                i = j + 1
            }
            return out
        }

        // MARK: Playing

        /// The open entry ended (switched away from, removed, failed or played out).
        private func endCurrent(reason: String, error: String? = nil) {
            guard playing else { return }
            playing = false
            var e: JSONValue = ["event": "end-file", "reason": .string(reason)]
            if case .object(var o) = e {
                if playlist.indices.contains(pos) { o["playlist_entry_id"] = .number(Double(playlist[pos].id)) }
                if let error { o["file_error"] = .string(error) }
                e = .object(o)
            }
            event(e)
        }

        private func stopEngine() {
            loadTask?.cancel()
            loadTask = nil
            loadGeneration += 1
            if playing || pos >= 0 { engine.stop() }
            playing = false
        }

        /// Start entry `index`, ending whatever plays.
        private func play(_ index: Int) {
            endCurrent(reason: "stop")
            loadTask?.cancel()
            loadGeneration += 1
            let generation = loadGeneration
            pos = index
            update("playlist-pos", .number(Double(index)))
            let entry = playlist[index]
            let start = entry.locate(entry.start ?? 0)
            part = start.part
            changingPart = false
            playing = true
            tracks = []
            chapters = []
            update("eof-reached", false)
            update("idle-active", false)
            update("time-pos", nil)
            update("duration", nil)
            update("chapter-list", [])
            update("chapter", nil)
            update("aid", false)
            update("sid", false)
            event(["event": "start-file", "playlist_entry_id": .number(Double(entry.id))])
            engine.setRemoteQueue(hasPrevious: index > 0, hasNext: index + 1 < playlist.count)
            open(entry, at: start.seconds, generation: generation)
        }

        /// Go on with another file of the open entry; the tracks picked stay picked.
        private func openPart(_ index: Int, at seconds: Double) {
            guard let entry else { return }
            let audio = props["aid"]?.intValue.flatMap { audioIndex(ofTrack: $0) }
            let subtitle = props["sid"]?.intValue.flatMap { self.subtitle(ofTrack: $0) }
            part = index
            changingPart = true
            loadTask?.cancel()
            loadGeneration += 1
            update("time-pos", .number(entry.offset(of: index) + seconds))
            open(entry, at: seconds, generation: loadGeneration, audio: audio, subtitle: subtitle)
        }

        /// Hand part `part` of `entry` to the engine.
        private func open(
            _ entry: Entry, at seconds: Double, generation: Int, audio: Int? = nil, subtitle: EngineSubtitle? = nil
        ) {
            let part = part
            let text = entry.parts.indices.contains(part) ? entry.parts[part].url : entry.url
            guard let url = Shim.url(text) else {
                failed("Cannot open \(text)", generation)
                return
            }
            let hint = entry.hint
            let load = EngineLoad(
                url: url, startSeconds: seconds, httpHeaders: url.isFileURL ? [:] : headers,
                audioStreamIndex: audio, subtitle: subtitle,
                externalSubtitles: entry.sidecars.compactMap { s in
                    let file = s.files.flatMap { $0.indices.contains(part) ? $0[part] : nil } ?? s.url
                    return Shim.url(file).map {
                        ExternalSubtitle(
                            url: $0, title: s.title ?? "Subtitles", language: s.language, forced: s.forced ?? false,
                            hearingImpaired: s.hearingImpaired ?? false, format: s.format)
                    }
                },
                audioOnly: hint?.audioOnly ?? false, live: hint?.live ?? false,
                nowPlaying: NowPlayingCard(
                    title: hint?.title ?? entry.title ?? "", subtitle: hint?.subtitle,
                    artwork: hint?.artwork.flatMap(URL.init(string:)),
                    durationSeconds: hint?.durationMs.map { Double($0) / 1000 }),
                timeline: entry.total.map { EngineTimeline(offsetSeconds: entry.offset(of: part), totalSeconds: $0) })
            let engine = engine
            loadTask = Task { [weak self] in
                do {
                    try await engine.load(load)
                } catch is CancellationError {
                } catch {
                    self?.failed(errorText(error), generation)
                }
            }
        }

        nonisolated static func url(_ text: String) -> URL? {
            if text.hasPrefix("/") { return URL(fileURLWithPath: text) }
            return URL(string: text)
        }

        /// The open entry could not be played: tell the core, then move on like mpv.
        private func failed(_ message: String, _ generation: Int) {
            guard generation == loadGeneration, playing else { return }
            log.warn("could not play: \(message)")
            endCurrent(reason: "error", error: message)
            advance()
        }

        /// After an entry ended: the next one, the first again (repeat all), or idle.
        private func advance() {
            if pos + 1 < playlist.count {
                play(pos + 1)
            } else if props["loop-playlist"]?.stringValue == "inf", !playlist.isEmpty {
                play(0)
            } else {
                finishPlaylist()
            }
        }

        /// Nothing left to play: idle, as mpv waits for the next file.
        private func finishPlaylist() {
            endCurrent(reason: "stop")
            loadTask?.cancel()
            loadGeneration += 1
            engine.stop()
            pos = -1
            update("playlist-pos", -1)
            update("idle-active", true)
            event(["event": "idle"])
            engine.setRemoteQueue(hasPrevious: false, hasNext: false)
        }

        private func ended() {
            guard playing else { return }
            if let entry, part + 1 < entry.parts.count {
                openPart(part + 1, at: 0)
                return
            }
            if props["loop-file"]?.stringValue == "inf" || props["loop-file"]?.boolValue == true {
                if part > 0 {
                    openPart(0, at: 0)
                    return
                }
                let engine = engine
                Task {
                    await engine.seek(toSeconds: 0)
                    engine.play()
                }
                return
            }
            let keepOpen = props["keep-open"]?.stringValue ?? "no"
            let last = pos + 1 >= playlist.count && props["loop-playlist"]?.stringValue != "inf"
            if keepOpen == "always" || (keepOpen == "yes" && last) {
                update("eof-reached", true)
                update("pause", true)
                return
            }
            endCurrent(reason: "eof")
            advance()
        }

        // MARK: The engine's events

        private func onEngine(_ e: EngineEvent) {
            guard conn != nil else { return }
            switch e {
            case .loaded(let duration, let tracks, let chapters):
                guard playing else { return }
                self.tracks = tracks
                update("track-list", trackList())
                if changingPart {
                    // Still the same item to the core: only the picture moved on to its next file.
                    changingPart = false
                    let speed = props["speed"]?.doubleValue ?? 1
                    if speed != 1 { engine.setRate(speed) }
                    if props["pause"]?.boolValue == true { engine.pause() }
                    event(["event": "playback-restart"])
                    return
                }
                // The chapters of one file don't cover the others.
                let chapters = entry?.parts.isEmpty == false ? [] : chapters
                self.chapters = chapters
                event(["event": "file-loaded"])
                update("duration", JSONValue(entry?.total ?? duration))
                update(
                    "chapter-list",
                    .array(chapters.map { ["title": .string($0.title), "time": .number($0.startSeconds)] }))
                update("pause", .bool(engine.isPaused))
                let speed = props["speed"]?.doubleValue ?? 1
                if speed != 1 { engine.setRate(speed) }
                event(["event": "playback-restart"])
            case .time(let inPart):
                guard !changingPart else { return }
                let seconds = (entry?.offset(of: part) ?? 0) + inPart
                update("time-pos", .number(seconds))
                let chapter = chapters.lastIndex { $0.startSeconds <= seconds + 0.25 }
                update("chapter", JSONValue(chapter))
            case .paused(let paused):
                guard !changingPart else { return }
                update("pause", .bool(paused))
            case .diagnostics(let d):
                update("paused-for-cache", .bool(d.buffering))
                update("demuxer-cache-duration", JSONValue(d.bufferedSeconds))
                update("hwdec-current", JSONValue(d.decoder))
                update("frame-drop-count", .number(Double(d.droppedFrames ?? 0)))
                app?.engineDiagnosticsChanged(d)
            case .audioTrack(let index):
                update("aid", audioTrackId(index))
            case .subtitleTrack(let sub):
                update("sid", subtitleTrackId(sub))
            case .ended:
                ended()
            case .failed(let message, _):
                failed(message, loadGeneration)
            }
        }
    }
}
