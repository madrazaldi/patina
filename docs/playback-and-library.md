# Playback and library guide

## First launch

Install mpv 0.38 or later. Open Patina, check the player status, sign in and choose a server. In **Settings → Player**, test the executable or choose a different one. **Check for updates** queries the latest stable GitHub release when Patina opens. It is disabled by default and never installs anything.

The terminal client can diagnose setup before sign-in. To share a report, choose a new path. The report uses an allow-list of status fields, excludes raw error text, and never includes URLs, tokens, paths or library names.

```sh
patina-tui doctor
patina-tui doctor --network --json --export patina-diagnostics.json
patina-tui update
```

On a personal machine, run `patina-tui credentials system` once to migrate the Plex, direct server and Seerr credentials to Keychain, Credential Manager or Linux Secret Service. Keep the store unlocked while using either client. Use `patina-tui credentials file` while the vault is accessible to migrate back to the private settings file for headless use. Back up the config before migrating. The install ID identifies the vault entry. The iOS app uses Keychain independently.

## Pick a player

Desktop and terminal use the external mpv executable by default, including its normal configuration. **Settings → Player → Integrated player** enables an experimental desktop renderer at the next launch of playback. It requires libmpv 2. Install libmpv2 on Linux, use Homebrew mpv on macOS, or place mpv-2.dll alongside Patina on Windows. It uses a 960 × 540 software surface and its own libmpv settings. It does not load the external player's scripts, shaders or extra command-line arguments.

- Use **Mini player** to keep video over the library while browsing. **Expand** returns to the larger view. The external player has a floating, always-on-top window control.
- The player panel cycles audio and subtitle tracks, adjusts subtitle delay by 100 ms, changes subtitle size and color, and toggles mpv statistics. The stats script must be installed.
- Pick a speed during an episode and choose **Remember speed for this show**. Choose 1× and remember again to restore normal speed.
- Choose a break between episodes. Press Play to resume early. Set the break to Off for uninterrupted autoplay.
- Drag the seek bar for preview images on indexed Plex media. The time remains available when a server has no thumbnails.
- **Settings → Appearance → Reduce motion** replaces loading spinners with text. The seek bar supports arrow keys, Page Up and Down, Home and End.

## Choose a server and version

Enable **Search all servers**, open a grouped result and check the recommendation. Patina asks each available server for track details. After the first usable reply it waits at most 800 ms for others. It weighs bitrate, preferred server order, resolution, codec, HDR, audio and subtitle languages, then favors a local connection. The default remote ceiling is 12,000 kbps, with 2,000 kbps for relay connections. This is a configurable bandwidth estimate. Use the normal copy buttons to override the suggestion. Patina never silently switches editions in the middle of playback.

```sh
patina-tui network --prefer Home,Family --remote-kbps 8000
patina-tui recommend "Film name"
patina-tui recommend "Film name" --result 1 --play
```

## Browse and discover

Choose **Customize Home** to enable combined Continue Watching, Recently Added, recent episodes, unfinished shows, random unwatched episodes and upcoming releases with future dates in Plex. Enable **Tonight’s picks and saved views** to add movie suggestions and your saved library filters. The same options are available on iOS. Each copy retains its own resume point and reports playback to its original server.

With **Search all servers** enabled, clear the query to browse combined libraries, watchlist matches and grouped results. Choose a title to compare copies. The CLI exposes grouped results, server response times and availability. Library offsets apply to each section. Pages populate a local, account-specific index of title names and server names. Cached search works without a network connection. Only downloaded files are playable offline.

```sh
patina-tui unified continue
patina-tui unified recent
patina-tui unified library --start 0 --limit 100 --json
patina-tui cached "Film name"
patina-tui unified watchlist
patina-tui unified calendar
patina-tui unified backlog
patina-tui unified episodes
patina-tui unified random
patina-tui tonight --minutes 95 --theme Comedy
patina-tui stats --year 2025
patina-tui stats --json
```

Movies rated 3/10 or less are excluded from picks. Without a theme, Tonight uses genres from personal history when available. The recommendation logic runs locally. Activity → History → My watch statistics shows plays, repeat views, completion where known, popular titles and genres, yearly totals and a daily heatmap. Calendar dates use UTC. Watch time is estimated from Plex durations and offsets. Plex history can omit genre, duration and completion data. History access depends on server permissions.

## Take media offline

The item page downloads the version selected in the picker. Otherwise the automatic playback preferences apply. A queued version is pinned, so reordering versions on Plex cannot change it. Remove the existing download to replace it. Selected external subtitles are saved with the video. Split movies use one mpv edit decision list for playback and seeking on desktop and terminal. iOS and offline conversion currently require a single file.

```sh
patina-tui downloads add 100 --version 2
patina-tui downloads add 101 --height 720
patina-tui downloads schedule --hours 22-06 --kib-s 2048 --wifi-only true
patina-tui downloads schedule --hours any --kib-s 0 --wifi-only false
patina-tui downloads storage
patina-tui sync
patina-tui sync --retry
```

Versions start at 1. Local conversion needs ffmpeg and enough space for the original and the converted copy. Available heights are 360, 480, 720 and 1080. It saves long-term storage but still downloads the original. Schedules use UTC. Leave a client open to run scheduled transfers. Wi-Fi restriction waits if the route cannot be classified. Smart downloads defer titles of unknown size when a budget applies.

Final playback changes are saved before network delivery. After an outage the client checks for newer server activity before replaying changes for that account and server. Use **Downloads → Sync now** to retry pending updates. No credentials are written to the progress file.
