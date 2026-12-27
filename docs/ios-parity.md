# iOS parity

The iPhone and iPad app runs the same Rust core, so a feature that lives in `crates/core` behaves the same there. This table says what the app shows of it. The core's shared screens (`screens.rs`) and settings (`form.rs`) are drawn natively in all three front ends, so a new screen or setting appears here without Swift changes.

| Feature | iOS | Notes |
|---|---|---|
| Recommended version, versions on all servers, reasons | Yes | In every title's menu |
| Suggestion when playback keeps stopping | Yes | On the player |
| All servers: Continue Watching, Recently Added, movies, shows, watchlist | Yes | Discover, and on Home when turned on |
| Server health, latency, preferred order | Yes | Discover → Servers |
| Films in several files | Yes | Played one after the other on one timeline, with a short load between files |
| Player in the app | Yes | Always; there is no mpv on iOS |
| Audio and subtitle choice, style, size, timing | Yes | Subtitles with their own look (ASS) keep it |
| Audio timing | No | The engine keeps sound and picture on one clock |
| Seek previews | Yes | The server's pictures, else what is buffered |
| Picture in picture, mini player | Yes | The system's picture in picture |
| Countdown, intermissions, speed per show | Yes | |
| Download quality, version, subtitles, Wi-Fi only, hours, speed limit | Yes | Transfers run while the app is open |
| Storage, sync queue, offline browsing | Yes | |
| Tonight, unfinished shows, calendar, not interested, Home rows | Yes | |
| Statistics and year in review | Yes | |
| Setup guide, diagnostics, report | Yes | Without the mpv checks |
| Update check, installers, credential choice | No | The app store or sideloading tool updates the app; tokens are always in the Keychain |
| Discord Rich Presence, mpv settings | No | No equivalent |

`ios/PatinaKit/Tests/PatinaCoreTests/BridgeTests.swift` runs the Swift side against the real core and the mock server: every shared screen and setting is decoded, and a film in two files is played through the core's player with a stand-in engine.
