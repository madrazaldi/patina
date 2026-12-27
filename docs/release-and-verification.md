# Release and verification

## Installers

The tag workflow retains the portable archives and adds a Debian package, a per-user Windows installer using Inno Setup and a macOS disk image. Test each on a clean host before publishing the draft. macOS notarization applies to the app on the DMG. The terminal archive remains separate.

Configure these repository secrets for the macOS job.

| Secret | Value |
|---|---|
| APPLE_P12 | Base64-encoded Developer ID Application certificate and private key |
| APPLE_P12_PASSWORD | Password of the P12 |
| APPLE_SIGN_ID | Developer ID Application signing identity |
| APPLE_ID | Notary service Apple ID |
| APPLE_TEAM_ID | Developer team ID |
| APPLE_APP_PASSWORD | App-specific password for the notary service |

Without APPLE_P12 the workflow explicitly warns and produces an ad-hoc signed, unnotarized disk image. If a certificate is provided, failures in signing, verification, submission, stapling or assessment fail the job. Never put credentials in repository files.

## Test matrix

- Run `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --locked`. Rust 1.92 is the declared workspace floor. CI also checks the workspace on that toolchain.
- Run `cargo test -p patina-core --test reliability -- --ignored --test-threads=1 mpv_` with mpv and ffmpeg. The split-title test starts playback beyond the first segment.
- Run `cargo test -p patina-mpv renders_clip -- --ignored` with libmpv 2 and ffmpeg. This test checks decoded pixels without a GUI.
- Run `cargo test -p patina-core --test catalogue -- --ignored --nocapture` to time grouping two server copies of 10,000, 50,000 and 100,000 titles.
- Run **Desktop visual comparison** manually against a known-good ref. The job starts isolated mock services, captures Settings, Library and Details under Xvfb and uploads before, after and difference images. Normalized RMSE above 0.12 fails the check. Review smaller changes manually, especially keyboard focus, text truncation and contrast.
- On macOS, run `PROFILE=dev ios/build-core.sh` then `swift test` from ios/PatinaKit. CI requires both the package tests and simulator build. iOS uses AetherEngine and Keychain. The optional libmpv surface, mpv configuration and CLI tools apply to desktop systems only.

## Manual acceptance

1. Keep a different account active in another client. Block timeline writes, finish playback, quit, reconnect and verify the completion syncs only for the original user. Repeat with newer progress on another device.
2. Try a local and remote copy, change the network ceiling, and override the recommendation. Verify the playing server receives each update.
3. Download a split movie with subtitles, disable networking, seek into the second part, quit and resume. Reorder media versions between queueing and fetching.
4. Test the login screen, Home toggles, player controls and History using keyboard navigation and the platform screen reader. Verify reduced motion and correct focus after closing the copy dialog.
