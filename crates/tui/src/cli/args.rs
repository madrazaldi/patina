//! The command line: subcommands, their arguments and flags.

#[allow(unused_imports)]
use super::*;

#[derive(Parser)]
#[command(name = "patina-tui", version, about = "A fast terminal client for Plex", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum FeedArg {
    Continue,
    Recent,
    Library,
    Watchlist,
    Episodes,
    Backlog,
    Calendar,
    Random,
}

#[derive(Subcommand)]
pub enum Command {
    /// Store credentials in the OS vault or the private settings file (headless mode).
    Credentials {
        #[arg(value_parser=["system","file"])]
        storage: String,
    },
    /// Browse grouped titles and server availability. Library pages also populate the offline catalogue.
    Unified {
        #[arg(value_enum)]
        feed: FeedArg,
        #[arg(long, default_value_t = 0)]
        start: u32,
        #[arg(long, default_value_t = 40)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
    /// Offline search of the cached title index.
    Cached { query: Option<String> },
    /// Choose a copy using connection type, bandwidth and media preferences.
    Recommend {
        query: String,
        #[arg(long)]
        play: bool,
        #[arg(long, default_value_t = 1)]
        result: usize,
    },
    /// Set preferred servers (comma-separated names or IDs) or the remote bandwidth limit.
    Network {
        #[arg(long, value_delimiter = ',')]
        prefer: Vec<String>,
        #[arg(long)]
        remote_kbps: Option<u32>,
    },
    /// Personal watch history and year in review (UTC).
    Stats {
        #[arg(long)]
        year: Option<i32>,
        #[arg(long)]
        json: bool,
    },
    /// Choose a film by available time and genre, with automatic genre suggestions.
    Tonight {
        #[arg(long, default_value_t = 120)]
        minutes: u32,
        #[arg(long)]
        theme: Option<String>,
        #[command(flatten)]
        out: Output,
    },
    /// Check mpv, IPC and storage. Optionally check Plex connectivity and export a redacted report.
    Doctor {
        #[arg(long)]
        network: bool,
        #[arg(long)]
        export: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Check GitHub for a new stable release.
    Update,
    /// Show this account's pending playback changes and optionally retry.
    Sync {
        #[arg(long)]
        retry: bool,
    },
    /// Sign in with plex.tv and choose a server (or pass --url and --token).
    Login {
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Forget the saved sign-in.
    Logout,
    /// List servers on your account; `--switch` picks a different one.
    Servers {
        #[arg(long)]
        switch: bool,
    },
    /// Show server details and activity.
    Info,
    /// List library sections.
    Libraries(Output),
    /// List any Plex path (`/library/...`) or an item's children by rating key.
    Ls {
        target: String,
        #[command(flatten)]
        out: Output,
    },
    /// Search the server, or every server of the account with `--all-servers`.
    Search {
        query: String,
        /// Search all servers on your account; one result per title, with each server's copy.
        #[arg(long)]
        all_servers: bool,
        #[command(flatten)]
        out: Output,
    },
    /// Pick something to watch: a few random candidates that fit what you feel like.
    Pick(PickArgs),
    /// Continue watching (in-progress and next-up items).
    Continue(Output),
    /// Recently added items.
    Recent {
        #[arg(short = 'n', default_value_t = 30)]
        limit: usize,
        #[command(flatten)]
        out: Output,
    },
    /// Who is streaming from the server right now.
    Sessions(Output),
    /// Watch history.
    History {
        #[arg(short = 'n', default_value_t = 30)]
        limit: usize,
        #[command(flatten)]
        out: Output,
    },
    /// List playlists, or a playlist's items.
    Playlists {
        id: Option<String>,
        #[command(flatten)]
        out: Output,
    },
    /// Play an item (or a whole show/season/album/playlist) by rating key.
    Play {
        rating_key: String,
        /// Ignore the resume point.
        #[arg(long)]
        from_start: bool,
        /// Shuffle a container.
        #[arg(long)]
        shuffle: bool,
        /// `original`, or a transcode preset such as 1080p, 720p or 480p.
        /// Defaults to the configured quality.
        #[arg(long)]
        quality: Option<String>,
    },
    /// Play the queue that was playing when Patina last stopped, from where it stopped.
    Resume,
    /// Show your plex.tv watchlist, or add/remove an item by rating key.
    Watchlist {
        #[command(subcommand)]
        action: Option<WatchlistAction>,
        #[command(flatten)]
        out: Output,
    },
    /// List Plex Home users, or switch to one.
    Users {
        #[command(subcommand)]
        action: Option<UsersAction>,
    },
    /// Mark an item (or a whole show/season) watched or unwatched.
    Mark { state: MarkState, rating_key: String },
    /// Rate an item from 0 to 10 (omit the rating to clear it).
    Rate { rating_key: String, rating: Option<f64> },
    /// Scan libraries for new files: a section id or name, or all.
    Scan {
        section: Option<String>,
        /// Force a full metadata refresh.
        #[arg(long)]
        force: bool,
    },
    /// List downloads, or keep episodes downloaded automatically (smart downloads).
    Downloads {
        #[command(subcommand)]
        action: Option<DownloadsAction>,
        #[command(flatten)]
        out: Output,
    },
    /// Automatic audio, subtitle and version preferences for this profile or a show.
    Prefs {
        #[command(subcommand)]
        action: Option<PrefsAction>,
        /// A show's rating key; without it the profile's own rules.
        #[arg(long, global = true, value_name = "SHOW_RATING_KEY")]
        show: Option<String>,
        #[command(flatten)]
        out: Output,
    },
    /// Print a direct stream URL for an item (contains your token).
    Url { rating_key: String },
    /// Print the config file path.
    ConfigPath,
}

#[derive(clap::Args)]
pub struct PickArgs {
    /// `movie`, `show` or `any`.
    #[arg(long, default_value = "movie")]
    pub(super) kind: String,
    /// Include things you have already watched.
    #[arg(long)]
    pub(super) watched: bool,
    /// Longest running time in minutes (a film, or one episode of a show).
    #[arg(long)]
    pub(super) max_minutes: Option<u32>,
    /// Shortest running time in minutes.
    #[arg(long)]
    pub(super) min_minutes: Option<u32>,
    /// Genre; repeat for several (any of them).
    #[arg(long = "genre")]
    pub(super) genres: Vec<String>,
    /// Content rating such as PG-13; repeat for several (any of them).
    #[arg(long = "content-rating")]
    pub(super) content_ratings: Vec<String>,
    /// A library, by id or name; repeat for several. Defaults to every movie and show library.
    #[arg(long = "library")]
    pub(super) libraries: Vec<String>,
    #[arg(long)]
    pub(super) year_from: Option<i64>,
    #[arg(long)]
    pub(super) year_to: Option<i64>,
    /// Lowest audience rating, 0 to 10.
    #[arg(long)]
    pub(super) min_rating: Option<f64>,
    /// How many candidates to offer (1 to 12).
    #[arg(short = 'n', long = "count", default_value_t = 4)]
    pub(super) count: usize,
    /// Rating keys already offered, to get something new (repeat or comma-separate).
    #[arg(long = "exclude", value_delimiter = ',')]
    pub(super) exclude: Vec<String>,
    #[command(flatten)]
    pub(super) out: Output,
}

#[derive(clap::Args, Clone, Copy)]
pub struct Output {
    /// Print Plex's JSON instead of a table.
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(Subcommand)]
pub enum WatchlistAction {
    Add { rating_key: String },
    Remove { rating_key: String },
}

#[derive(Subcommand)]
pub enum UsersAction {
    /// Switch to a Home user by name (asks for their PIN if protected).
    Switch {
        user: String,
        #[arg(long)]
        pin: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum DownloadsAction {
    /// Download a title. Versions start at 1. Optional conversion uses local ffmpeg.
    Add {
        rating_key: String,
        #[arg(long)]
        version: Option<std::num::NonZeroUsize>,
        #[arg(long)]
        height: Option<u32>,
    },
    /// Group stored bytes by server and series or movie.
    Storage,
    /// Set the UTC start/end window (22-06 or any), bandwidth (0 for unlimited), or Wi-Fi restriction.
    Schedule {
        #[arg(long)]
        hours: Option<String>,
        #[arg(long)]
        kib_s: Option<u32>,
        #[arg(long,action=clap::ArgAction::Set)]
        wifi_only: Option<bool>,
    },
    /// Smart downloads: list the policies, or change them.
    Policy {
        #[command(subcommand)]
        action: Option<PolicyAction>,
        #[command(flatten)]
        out: Output,
    },
}

#[derive(Subcommand)]
pub enum PolicyAction {
    /// Keep the next N unwatched items of a show, season or playlist downloaded.
    Set {
        rating_key: String,
        /// How many unwatched items to keep.
        #[arg(long, default_value_t = 3)]
        keep: u32,
        /// Keep downloads after they are watched instead of removing them.
        #[arg(long)]
        keep_watched: bool,
    },
    /// Stop a policy from adding or removing downloads (by id, id prefix or rating key).
    Pause { policy: String },
    /// Turn a paused policy back on.
    Resume { policy: String },
    /// Delete a policy; its downloads stay unless --delete-files.
    Remove {
        policy: String,
        #[arg(long)]
        delete_files: bool,
    },
    /// Limit all downloads together to this many GB (`off` for no limit).
    Budget { limit: String },
    /// Bring downloads in line with the policies now.
    Run {
        /// Stay until the queued downloads finish.
        #[arg(long)]
        wait: bool,
    },
}

#[derive(Subcommand)]
pub enum PrefsAction {
    /// Change rules; fields you leave out stay as they are.
    Set {
        /// Audio languages in order of preference, e.g. eng,jpn (empty for none).
        #[arg(long, value_delimiter = ',')]
        audio: Option<Vec<String>>,
        /// Subtitle languages in order of preference (the audio ones when empty).
        #[arg(long, value_delimiter = ',')]
        subtitle_languages: Option<Vec<String>>,
        #[arg(long, value_parser = ["keep", "off", "always", "foreign"])]
        subtitles: Option<String>,
        #[arg(long, value_parser = ["auto", "prefer", "avoid", "only"])]
        forced: Option<String>,
        /// Skip commentary and audio-description tracks.
        #[arg(long, value_parser = ["avoid", "allow"])]
        commentary: Option<String>,
        #[arg(long, value_parser = ["any", "4k", "1080", "720", "sd"])]
        resolution: Option<String>,
        /// Preferred video codec, e.g. hevc or h264 (empty for any).
        #[arg(long)]
        codec: Option<String>,
        #[arg(long, value_parser = ["any", "prefer", "avoid"])]
        hdr: Option<String>,
    },
    /// Forget the rules (a show then follows the profile again).
    Clear,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum MarkState {
    Watched,
    Unwatched,
}
