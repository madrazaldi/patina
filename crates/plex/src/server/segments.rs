//! Reading a converted (transcoded) stream to its end, for keeping it as a file. The server
//! offers it as HLS: a playlist of short segments that appear as they are converted.

use std::collections::VecDeque;

use reqwest::StatusCode;
use url::Url;

use super::{PlexServer, TranscodeOptions};
use crate::client::Params;
use crate::error::{Error, Result};

/// What [`Segments::next`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment {
    Data(Vec<u8>),
    /// The server has not converted that far yet; ask again shortly.
    NotYet,
    End,
}

/// A media playlist, reduced to what joining its segments needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Playlist {
    /// Other playlists it lists (a master playlist), in order.
    pub variants: Vec<String>,
    /// The initialisation segment of fragmented MP4 streams.
    pub init: Option<String>,
    /// Segment addresses, with the sequence number of the first.
    pub segments: Vec<String>,
    pub first: u64,
    /// Nothing will be added.
    pub ended: bool,
}

impl Playlist {
    fn parse(text: &str) -> Self {
        let mut p = Self::default();
        let mut variant = false;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if line.starts_with("#EXT-X-STREAM-INF") {
                variant = true;
            } else if let Some(map) = line.strip_prefix("#EXT-X-MAP:") {
                p.init = map.split_once("URI=\"").and_then(|(_, rest)| rest.split('"').next()).map(str::to_string);
            } else if let Some(n) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                p.first = n.trim().parse().unwrap_or(0);
            } else if line.starts_with("#EXT-X-ENDLIST") {
                p.ended = true;
            } else if !line.starts_with('#') {
                if variant { p.variants.push(line.to_string()) } else { p.segments.push(line.to_string()) }
                variant = false;
            }
        }
        p
    }
}

/// A converted stream being read (see [`PlexServer::transcode_segments`]).
pub struct Segments {
    playlist: Url,
    pending: VecDeque<Url>,
    /// Sequence number of the segment after the last one queued.
    upto: u64,
    ended: bool,
    init_sent: bool,
}

impl PlexServer {
    /// Start converting `path` (`/library/metadata/<id>`) and read the result segment by segment.
    pub async fn transcode_segments(&self, path: &str, o: &TranscodeOptions) -> Result<Segments> {
        // The token goes in a header: errors quote the address.
        let mut start = self.url("/video/:/transcode/universal/start.m3u8")?;
        start.query_pairs_mut().extend_pairs(&self.transcode_params(path, o).0);
        let first = Playlist::parse(&self.hls(&start).await?);
        let mut out = Segments { playlist: start.clone(), pending: VecDeque::new(), upto: 0, ended: false, init_sent: false };
        match first.variants.first() {
            Some(v) => out.playlist = start.join(v)?,
            None => out.take(first)?,
        }
        Ok(out)
    }

    async fn hls(&self, url: &Url) -> Result<String> {
        let (bytes, _) = self.bytes(url.as_str(), &Params::new()).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl Segments {
    fn take(&mut self, list: Playlist) -> Result<()> {
        if let Some(init) = list.init.filter(|_| !self.init_sent) {
            self.pending.push_back(self.playlist.join(&init)?);
            self.init_sent = true;
        }
        for (i, uri) in list.segments.iter().enumerate() {
            let number = list.first + i as u64;
            if number >= self.upto {
                self.pending.push_back(self.playlist.join(uri)?);
                self.upto = number + 1;
            }
        }
        self.ended = list.ended;
        Ok(())
    }

    /// The next piece of the stream.
    pub async fn next(&mut self, server: &PlexServer) -> Result<Segment> {
        if self.pending.is_empty() {
            if self.ended {
                return Ok(Segment::End);
            }
            let list = Playlist::parse(&server.hls(&self.playlist).await?);
            self.take(list)?;
            if self.pending.is_empty() {
                return Ok(if self.ended { Segment::End } else { Segment::NotYet });
            }
        }
        let Some(url) = self.pending.front() else { return Ok(Segment::NotYet) };
        match server.bytes(url.as_str(), &Params::new()).await {
            Ok((bytes, _)) => {
                self.pending.pop_front();
                Ok(Segment::Data(bytes))
            }
            // Listed before it exists.
            Err(Error::Status { status, .. }) if status == StatusCode::NOT_FOUND.as_u16() || status == StatusCode::SERVICE_UNAVAILABLE.as_u16() => Ok(Segment::NotYet),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_master_and_media_playlists() {
        let master = Playlist::parse("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000\nsession/abc/base/index.m3u8\n");
        assert_eq!(master.variants, ["session/abc/base/index.m3u8"]);
        assert!(master.segments.is_empty());
        let media = Playlist::parse("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:3\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:3,\n00003.m4s\n#EXTINF:3,\n00004.m4s\n#EXT-X-ENDLIST\n");
        assert_eq!((media.first, media.init.as_deref(), media.ended), (3, Some("init.mp4"), true));
        assert_eq!(media.segments, ["00003.m4s", "00004.m4s"]);
    }

    #[test]
    fn a_growing_playlist_queues_each_segment_once() {
        let mut s = Segments { playlist: "http://h/a/index.m3u8".parse().unwrap(), pending: VecDeque::new(), upto: 0, ended: false, init_sent: false };
        s.take(Playlist::parse("#EXT-X-MAP:URI=\"i.mp4\"\n0.ts\n1.ts\n")).unwrap();
        s.take(Playlist::parse("#EXT-X-MAP:URI=\"i.mp4\"\n0.ts\n1.ts\n2.ts\n#EXT-X-ENDLIST\n")).unwrap();
        let queued: Vec<&str> = s.pending.iter().map(|u| u.path()).collect();
        assert_eq!(queued, ["/a/i.mp4", "/a/0.ts", "/a/1.ts", "/a/2.ts"]);
        assert!(s.ended);
    }
}
