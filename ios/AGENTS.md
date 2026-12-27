# ios/AGENTS.md

Guidance for the iOS app (iPhone and iPad). Read the root `AGENTS.md` first; this adds what differs.

The iOS app runs the same Rust core as the desktop app and the TUI (`crates/core`, through `crates/ffi`), with a SwiftUI front end and an in-app player built on [AetherEngine](https://github.com/superuser404notfound/AetherEngine) (FFmpeg demux over AVPlayer and VideoToolbox) instead of mpv. It has the desktop app's features. It does not share files with the desktop app or the TUI (iOS apps are sandboxed), but it writes the same formats.

## Layout

| Part | Role |
|---|---|
| `ios/Patina.xcodeproj` | The app target: entry point, assets, Info.plist (`ios/Patina-Info.plist` is merged into the generated one). Its `Patina/` folder is a synchronized group, so new files need no project edits. |
| `ios/PatinaKit` | Swift package with the app's side of the core; builds and tests on macOS. Run `ios/build-core.sh` first: it builds the Rust core as `Frameworks/PatinaCoreFFI.xcframework` and generates the Swift bindings. |
| `PatinaKit/Sources/PatinaFFI` | The generated bindings to `crates/ffi`. |
| `PatinaKit/Sources/PlexKit` | The Plex model types the screens read (`Sendable`, nonisolated), plus a Swift Plex client the core no longer needs. |
| `PatinaKit/Sources/SeerrKit` | The Seerr types the screens read, plus a Swift Seerr client. |
| `PatinaKit/Sources/PatinaCore` | The app's side of the core: `Bridge.swift` (`AppState`: starts the core, runs commands, delivers events, keeps secrets in the Keychain), `Commands/` (one typed wrapper per core command in `crates/ffi/src/commands.rs`), the types the screens read (decoded from the core's JSON), and `Player.swift`, which runs the core's mpv-style player commands on the app's `PlaybackEngine`. Defaults to `@MainActor`; plain value types are marked `nonisolated`. |
| `ios/PatinaApp` | Swift package with the iOS-only code, depending on PatinaKit, AetherEngine and [swift-libass](https://github.com/mihai8804858/swift-libass). |
| `PatinaApp/Sources/PatinaPlayer` | The `PlaybackEngine` (`PatinaCore/Playback/PlaybackEngine.swift`) over AetherEngine, plus the player surface, subtitles, gestures, Picture in Picture and Now Playing. ASS and SSA tracks are drawn by libass (`ASSRenderer`, `ASSSubtitles`) from the raw event lines, header and fonts AetherEngine hands over under `preserveASSMarkup`; other text formats by `SubtitleOverlay`. |
| `PatinaApp/Sources/PatinaUI` | Every screen. `RootView` is what the app shows. |

## Commands

```bash
cd ios/PatinaKit
swift build --target PlexKit                 # the backend builds on macOS
../build-core.sh                             # the Rust core, once and after Rust changes
swift test                                   # PlexKitTests, SeerrKitTests, PatinaCoreTests (no simulator needed)
swift test --filter PlexKitTests             # one target

# The player and the screens are iOS-only; build the app for the simulator:
cd ios && xcodebuild -project Patina.xcodeproj -scheme Patina -destination 'generic/platform=iOS Simulator' build -quiet
```

Run the app against the mock server (`tools/mock_pms.py`, and `tools/mock_seerr.py` for Requests), as the root `AGENTS.md` describes: the simulator reaches it at `http://127.0.0.1:32499`. Sign in with "Connect to a server" (URL and token `x`).

Debug builds read these launch environment variables (`SIMCTL_CHILD_<name>` with `xcrun simctl launch`):

- `PATINA_SIGNIN=<url>|<token>` signs in to a server on start.
- `PATINA_ROUTE=/item/<ratingKey>` (any route, as on the desktop) opens a page on start.
- `PATINA_PLAY=<ratingKey>` starts playing an item on start.

## How the app uses the core

- **Behaviour lives in Rust.** A change to what the app does (sessions, playback, downloads, smart downloads, preferences, Seerr, administration) goes in `crates/core` and, when the app needs a new command, in `crates/ffi/src/commands.rs`. Swift only wraps it: add a `Commands` function with the command's arguments as labels and decode the reply into a `Codable` type that matches the Rust shape (camelCase keys unless the Rust type says otherwise).
- **Commands.** `app.call`/`app.run` are async; `app.callNow`/`app.runNow` block for the quick ones the screens read while drawing (snapshot, settings, playback state, the downloads list). Progress goes through `app.watch` and a `progressId` argument.
- **The player.** The core drives playback through an mpv-style connection (`engine_send` and `engineReceive`); `Player.Shim` answers it with the app's `PlaybackEngine` and turns the engine's events into mpv's property changes and events.
- **Shared screens and settings.** `CoreScreen.swift` draws what `crates/core/src/screens.rs` describes and `SharedSettings.swift` what `form.rs` does. Add a screen, row, action or setting there, in Rust, before writing a Swift one. What the app has and lacks is in `docs/ios-parity.md`.
- **What iOS changes:** settings are `config.json` in Application Support, with the same keys as `config.toml`; tokens are kept in the Keychain. Downloads go to `Documents/Downloads`, which the Files app shows, and transfer while the app is open (the core keeps their paths relative to that folder across app updates). Discord Rich Presence and the mpv-specific settings have no iOS equivalent.
- **Tests** use Swift Testing (`import Testing`). `PatinaCoreTests` check the wrappers against the real core and the types against the core's JSON; behaviour is tested in Rust. With `PATINA_MOCK=<url>` naming a running `tools/mock_pms.py`, they also sign in, read every screen and play a film in two files.

## UI

- SwiftUI, iOS 18+. `NavigationSplitView` with a sidebar on iPad, a `TabView` on iPhone (compact width). Dark only, with the user's accent (`ui.accent`).
- Navigation uses `Route` values (`/item/<ratingKey>`, `/library/<id>`, ... as in `web/src/lib/router.svelte.ts`), so any screen can link to any other without importing it.
- iPad with a keyboard gets the desktop shortcuts: ⌘K opens the command palette, ⌘F focuses search, ⌘Z undoes, and Space plays or pauses in the player.
