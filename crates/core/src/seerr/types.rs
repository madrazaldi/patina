//! The shapes front ends get from Seerr, and the rules that read Seerr's numbers.

#[allow(unused_imports)]
use super::*;

/// What went wrong talking to Seerr, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeerrError {
    pub(super) message: String,
    pub(super) status: Option<u16>,
}

impl SeerrError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), status: None }
    }

    pub fn with_status(message: impl Into<String>, status: u16) -> Self {
        Self { message: message.into(), status: Some(status) }
    }

    /// HTTP status, when Seerr answered.
    pub fn status(&self) -> Option<u16> {
        self.status
    }
}

impl fmt::Display for SeerrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SeerrError {}

pub type Result<T, E = SeerrError> = std::result::Result<T, E>;

/// Where a title stands in Seerr (its `MediaStatus`); `None` when nobody has requested it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    Unknown,
    Pending,
    Processing,
    Partial,
    Available,
    Blocklisted,
    Deleted,
}

/// A request's own state (`MediaRequestStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestState {
    Pending,
    Approved,
    Declined,
    Failed,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeerrMediaType {
    Movie,
    Tv,
}

impl SeerrMediaType {
    /// `movie` or `tv`, as Seerr's URLs and API spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            SeerrMediaType::Movie => "movie",
            SeerrMediaType::Tv => "tv",
        }
    }
}

impl FromStr for SeerrMediaType {
    type Err = SeerrError;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "movie" => Ok(SeerrMediaType::Movie),
            "tv" => Ok(SeerrMediaType::Tv),
            other => Err(SeerrError::new(format!("Unknown media type {other}."))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrTitle {
    pub media_type: SeerrMediaType,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub overview: String,
    /// TMDB poster URL.
    pub poster: Option<String>,
    /// TMDB backdrop URL.
    pub backdrop: Option<String>,
    /// TMDB vote average, 0-10.
    pub rating: Option<f64>,
    pub status: Option<Availability>,
    pub status_4k: Option<Availability>,
    /// Rating key of the copy on the Plex server Seerr syncs with, once available
    /// (checked against this server in [`details`]).
    pub rating_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrSeason {
    pub number: i64,
    pub name: String,
    pub episodes: Option<i64>,
    pub air_date: Option<String>,
    pub status: Option<Availability>,
    pub status_4k: Option<Availability>,
    /// State of the newest open request covering it, if any.
    pub requested: Option<RequestState>,
    pub requested_4k: Option<RequestState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrRequest {
    pub id: i64,
    pub state: RequestState,
    pub media_type: SeerrMediaType,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub is_4k: bool,
    pub seasons: Vec<i64>,
    pub requested_by: String,
    /// Requested by the signed-in Seerr user.
    pub mine: bool,
    pub created_at: Option<String>,
    /// Availability of the title itself.
    pub status: Option<Availability>,
}

/// A title with everything its Seerr page shows. Derefs to the [`SeerrTitle`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrDetails {
    #[serde(flatten)]
    pub base: SeerrTitle,
    pub tagline: String,
    pub genres: Vec<String>,
    /// Minutes (an episode's, for shows).
    pub runtime: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub seasons: Vec<SeerrSeason>,
    pub requests: Vec<SeerrRequest>,
}

impl std::ops::Deref for SeerrDetails {
    type Target = SeerrTitle;
    fn deref(&self) -> &SeerrTitle {
        &self.base
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeerrPage<T> {
    pub page: u32,
    pub pages: u32,
    pub results: Vec<T>,
}

/// What the signed-in Seerr user may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrCan {
    pub request_movie: bool,
    pub request_tv: bool,
    pub request_4k_movie: bool,
    pub request_4k_tv: bool,
    /// Choose the Radarr/Sonarr server, quality profile and folder.
    pub advanced: bool,
    /// Approve, decline, retry and delete anyone's requests.
    pub manage: bool,
}

/// The signed-in Seerr user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeerrUser {
    pub id: i64,
    pub name: String,
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeerrStatus {
    pub url: String,
    /// How Patina signs in.
    pub auth: SeerrAuthKind,
    pub version: Option<String>,
    pub user: SeerrUser,
    pub can: SeerrCan,
}

/// The instance as configured, without talking to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeerrConfig {
    pub url: String,
    pub auth: SeerrAuthKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestProfile {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestRootFolder {
    pub path: String,
    pub free_space: Option<f64>,
}

/// A Radarr or Sonarr server to send a request to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestOptionServer {
    pub id: i64,
    pub name: String,
    pub is_default: bool,
    pub active_profile_id: Option<i64>,
    pub active_directory: Option<String>,
    pub profiles: Vec<RequestProfile>,
    pub root_folders: Vec<RequestRootFolder>,
}

/// A request to make. Without the optional parts Seerr picks its defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRequest {
    pub media_type: SeerrMediaType,
    pub tmdb_id: i64,
    /// Shows only.
    #[serde(default)]
    pub tvdb_id: Option<i64>,
    /// Shows only: the season numbers, at least one.
    #[serde(default)]
    pub seasons: Vec<i64>,
    #[serde(default)]
    pub is_4k: bool,
    #[serde(default)]
    pub server_id: Option<i64>,
    #[serde(default)]
    pub profile_id: Option<i64>,
    #[serde(default)]
    pub root_folder: Option<String>,
}

impl NewRequest {
    pub fn movie(tmdb_id: i64) -> Self {
        Self { media_type: SeerrMediaType::Movie, tmdb_id, tvdb_id: None, seasons: vec![], is_4k: false, server_id: None, profile_id: None, root_folder: None }
    }

    pub fn tv(tmdb_id: i64, seasons: Vec<i64>) -> Self {
        Self { media_type: SeerrMediaType::Tv, seasons, ..Self::movie(tmdb_id) }
    }
}

/// Seerr's permission bits (`server/lib/permissions.ts`). `ADMIN` implies all of them.
pub mod permission {
    pub const ADMIN: i64 = 2;
    pub const MANAGE_REQUESTS: i64 = 16;
    pub const REQUEST: i64 = 32;
    pub const REQUEST_4K: i64 = 1024;
    pub const REQUEST_4K_MOVIE: i64 = 2048;
    pub const REQUEST_4K_TV: i64 = 4096;
    pub const REQUEST_ADVANCED: i64 = 8192;
    pub const REQUEST_MOVIE: i64 = 262144;
    pub const REQUEST_TV: i64 = 524288;
}

/// Whether `permissions` grant any of `wanted` (admins have them all).
pub fn has_any(permissions: i64, wanted: &[i64]) -> bool {
    if permissions & permission::ADMIN != 0 {
        return true;
    }
    wanted.iter().any(|p| permissions & p != 0)
}

/// Which kinds of title have a 4K server set up in Seerr.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Has4k {
    pub movie: bool,
    pub tv: bool,
}

/// What the user may do, given which kinds have a 4K server set up.
pub fn capabilities(permissions: i64, has_4k: Has4k) -> SeerrCan {
    use permission::*;
    SeerrCan {
        request_movie: has_any(permissions, &[REQUEST, REQUEST_MOVIE]),
        request_tv: has_any(permissions, &[REQUEST, REQUEST_TV]),
        request_4k_movie: has_4k.movie && has_any(permissions, &[REQUEST_4K, REQUEST_4K_MOVIE]),
        request_4k_tv: has_4k.tv && has_any(permissions, &[REQUEST_4K, REQUEST_4K_TV]),
        advanced: has_any(permissions, &[REQUEST_ADVANCED, MANAGE_REQUESTS]),
        manage: has_any(permissions, &[MANAGE_REQUESTS]),
    }
}

/// A title's availability from Seerr's `MediaStatus` number.
pub fn availability(n: Option<i64>) -> Option<Availability> {
    Some(match n? {
        1 => Availability::Unknown,
        2 => Availability::Pending,
        3 => Availability::Processing,
        4 => Availability::Partial,
        5 => Availability::Available,
        6 => Availability::Blocklisted,
        7 => Availability::Deleted,
        _ => return None,
    })
}

/// A request's state from Seerr's `MediaRequestStatus` number; unknown numbers read as pending.
pub fn request_state(n: i64) -> RequestState {
    match n {
        2 => RequestState::Approved,
        3 => RequestState::Declined,
        4 => RequestState::Failed,
        5 => RequestState::Completed,
        _ => RequestState::Pending,
    }
}

/// Image sizes of TMDB artwork that Patina asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmdbSize {
    W500,
    W1280,
}

/// TMDB artwork URL for a Seerr image path (absolute URLs pass through).
pub fn tmdb_image(path: Option<&str>, size: TmdbSize) -> Option<String> {
    let path = path.filter(|p| !p.is_empty())?;
    if path.starts_with("http://") || path.starts_with("https://") {
        return Some(path.to_owned());
    }
    let size = match size {
        TmdbSize::W500 => "w500",
        TmdbSize::W1280 => "w1280",
    };
    Some(format!("https://image.tmdb.org/t/p/{size}{}{path}", if path.starts_with('/') { "" } else { "/" }))
}
