//! Turning Seerr's raw results into titles, requests and seasons.

#[allow(unused_imports)]
use super::*;

/// `Number.parseInt(date.slice(0, 4), 10)`: the leading digits of the first four characters.
pub(super) fn year_of(date: Option<&str>) -> Option<i32> {
    let head: String = date?.chars().take(4).collect();
    let head = head.trim_start();
    let (sign, digits) = match head.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, head.strip_prefix('+').unwrap_or(head)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<i32>().ok().map(|y| sign * y)
}

/// The first of `names` that is not empty.
pub(super) fn first_set<'a>(names: &[Option<&'a str>]) -> Option<&'a str> {
    names.iter().copied().flatten().find(|n| !n.is_empty())
}

pub(super) fn user_name(u: Option<&RawUser>) -> String {
    let Some(u) = u else { return "Unknown".into() };
    let email = u.email.as_deref();
    first_set(&[u.display_name.as_deref(), u.username.as_deref(), u.plex_username.as_deref(), u.jellyfin_username.as_deref(), email])
        .map_or_else(|| format!("User {}", u.id), str::to_owned)
}

/// What a search result, a movie and a show have in common.
pub(super) struct View<'a> {
    pub(super) id: i64,
    pub(super) title: Option<&'a str>,
    pub(super) name: Option<&'a str>,
    pub(super) release_date: Option<&'a str>,
    pub(super) first_air_date: Option<&'a str>,
    pub(super) overview: Option<&'a str>,
    pub(super) poster_path: Option<&'a str>,
    pub(super) backdrop_path: Option<&'a str>,
    pub(super) vote_average: Option<f64>,
    pub(super) info: Option<&'a RawMediaInfo>,
}

impl<'a> From<&'a RawResult> for View<'a> {
    fn from(r: &'a RawResult) -> Self {
        View {
            id: r.id,
            title: r.title.as_deref(),
            name: r.name.as_deref(),
            release_date: r.release_date.as_deref(),
            first_air_date: r.first_air_date.as_deref(),
            overview: r.overview.as_deref(),
            poster_path: r.poster_path.as_deref(),
            backdrop_path: r.backdrop_path.as_deref(),
            vote_average: r.vote_average,
            info: r.media_info.as_ref(),
        }
    }
}

impl<'a> From<&'a RawMovieDetails> for View<'a> {
    fn from(r: &'a RawMovieDetails) -> Self {
        View {
            id: r.id,
            title: r.title.as_deref(),
            name: None,
            release_date: r.release_date.as_deref(),
            first_air_date: None,
            overview: r.overview.as_deref(),
            poster_path: r.poster_path.as_deref(),
            backdrop_path: r.backdrop_path.as_deref(),
            vote_average: r.vote_average,
            info: r.media_info.as_ref(),
        }
    }
}

impl<'a> From<&'a RawTvDetails> for View<'a> {
    fn from(r: &'a RawTvDetails) -> Self {
        View {
            id: r.id,
            title: None,
            name: r.name.as_deref(),
            release_date: None,
            first_air_date: r.first_air_date.as_deref(),
            overview: r.overview.as_deref(),
            poster_path: r.poster_path.as_deref(),
            backdrop_path: r.backdrop_path.as_deref(),
            vote_average: r.vote_average,
            info: r.media_info.as_ref(),
        }
    }
}

pub(super) fn title_from(media_type: SeerrMediaType, v: View) -> SeerrTitle {
    let (primary, date) = match media_type {
        SeerrMediaType::Movie => (v.title, v.release_date),
        SeerrMediaType::Tv => (v.name, v.first_air_date),
    };
    let info = v.info;
    SeerrTitle {
        media_type,
        tmdb_id: v.id,
        title: primary.or(v.title).or(v.name).unwrap_or("Untitled").to_owned(),
        year: year_of(date),
        overview: v.overview.unwrap_or("").to_owned(),
        poster: tmdb_image(v.poster_path, TmdbSize::W500),
        backdrop: tmdb_image(v.backdrop_path, TmdbSize::W1280),
        rating: v.vote_average.filter(|r| *r != 0.0 && !r.is_nan()),
        status: availability(info.and_then(|i| i.status)),
        status_4k: availability(info.and_then(|i| i.status4k)),
        // A title that arrived only in 4K is named by its 4K key.
        rating_key: first_set(&[info.and_then(|i| i.rating_key.as_deref()), info.and_then(|i| i.rating_key4k.as_deref())]).map(str::to_owned),
    }
}

/// Movies and shows of a search or discover page (people and collections are left out).
pub fn titles_from(results: &[RawResult]) -> Vec<SeerrTitle> {
    results
        .iter()
        .filter_map(|r| {
            let media_type = r.media_type.as_deref()?.parse().ok()?;
            Some(title_from(media_type, r.into()))
        })
        .collect()
}

/// What a request remembers of its title: a request only names its TMDB id.
#[derive(Debug, Clone)]
pub(super) struct Known {
    pub(super) title: String,
    pub(super) year: Option<i32>,
    pub(super) poster: Option<String>,
}

impl From<&SeerrTitle> for Known {
    fn from(t: &SeerrTitle) -> Self {
        Known { title: t.title.clone(), year: t.year, poster: t.poster.clone() }
    }
}

pub(super) fn request_from(r: &RawMediaRequest, me: Option<i64>, known: Option<&Known>) -> SeerrRequest {
    let media_type = r.kind.or(r.media.as_ref().and_then(|m| m.media_type)).unwrap_or(SeerrMediaType::Movie);
    let media = r.media.as_ref();
    let mut seasons: Vec<i64> = r.seasons.iter().map(|s| s.season_number).collect();
    seasons.sort_unstable();
    SeerrRequest {
        id: r.id,
        state: request_state(r.status.unwrap_or(0)),
        media_type,
        tmdb_id: media.and_then(|m| m.tmdb_id).unwrap_or(0),
        title: known.map(|k| k.title.clone()).unwrap_or_default(),
        year: known.and_then(|k| k.year),
        poster: known.and_then(|k| k.poster.clone()),
        is_4k: r.is4k,
        seasons,
        requested_by: user_name(r.requested_by.as_ref()),
        mine: me.is_some() && r.requested_by.as_ref().map(|u| u.id) == me,
        created_at: r.created_at.clone(),
        status: availability(if r.is4k { media.and_then(|m| m.status4k) } else { media.and_then(|m| m.status) }),
    }
}

/// Seasons of a show (without specials), with their availability and open requests.
pub fn seasons_from(tv: &RawTvDetails) -> Vec<SeerrSeason> {
    let info = tv.media_info.as_ref();
    let mut open: Vec<&RawMediaRequest> = info.map(|i| i.requests.iter().filter(|r| r.status != Some(3)).collect()).unwrap_or_default();
    open.sort_by(|a, b| a.created_at.as_deref().unwrap_or("").cmp(b.created_at.as_deref().unwrap_or("")));
    let requested = |n: i64, is_4k: bool| -> Option<RequestState> {
        let covers = |s: &RawRequestSeason| s.season_number == n;
        open.iter().rfind(|r| r.is4k == is_4k && r.seasons.iter().any(covers)).map(|r| request_state(r.status.unwrap_or(0)))
    };
    tv.seasons
        .iter()
        .filter(|s| s.season_number > 0)
        .map(|s| {
            let media = info.and_then(|i| i.seasons.iter().find(|m| m.season_number == s.season_number));
            SeerrSeason {
                number: s.season_number,
                name: s.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Season {}", s.season_number)),
                episodes: s.episode_count,
                air_date: s.air_date.clone(),
                status: availability(media.and_then(|m| m.status)),
                status_4k: availability(media.and_then(|m| m.status4k)),
                requested: requested(s.season_number, false),
                requested_4k: requested(s.season_number, true),
            }
        })
        .collect()
}
