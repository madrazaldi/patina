//! Preview pictures for seeking: Plex's "video preview thumbnails", a BIF file with one small
//! JPEG every few seconds. A server makes them only where its library settings say so.

use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use patina_plex::Params;

use crate::state::AppState;

const MAGIC: [u8; 8] = [0x89, b'B', b'I', b'F', 0x0d, 0x0a, 0x1a, 0x0a];

/// The pictures of one file.
#[derive(Debug, PartialEq)]
pub struct Bif {
    bytes: Vec<u8>,
    /// When each picture is from (ms), and where it is in `bytes`.
    frames: Vec<(i64, usize, usize)>,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

impl Bif {
    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        ensure!(bytes.starts_with(&MAGIC), "not a BIF file");
        let count = u32_at(&bytes, 12).unwrap_or(0) as usize;
        let step = i64::from(u32_at(&bytes, 16).filter(|s| *s > 0).unwrap_or(1000));
        ensure!(bytes.len() >= 64 + (count + 1) * 8, "the BIF index is cut short");
        let entry = |i: usize| u32_at(&bytes, 64 + i * 8).zip(u32_at(&bytes, 68 + i * 8)).unwrap_or((u32::MAX, 0));
        let mut frames = Vec::with_capacity(count);
        for i in 0..count {
            let ((at, from), (_, to)) = (entry(i), entry(i + 1));
            let (from, to) = (from as usize, to as usize);
            ensure!(from <= to && to <= bytes.len(), "a BIF picture is out of bounds");
            frames.push((i64::from(at) * step, from, to));
        }
        ensure!(!frames.is_empty(), "the BIF file is empty");
        Ok(Self { bytes, frames })
    }

    /// The JPEG shown at `ms`, and which picture it is.
    pub fn at(&self, ms: i64) -> (usize, &[u8]) {
        let i = self.frames.partition_point(|(at, ..)| *at <= ms).saturating_sub(1);
        let (_, from, to) = self.frames[i];
        (i, &self.bytes[from..to])
    }
}

/// This module's share of [`AppState`]: the pictures of the file seeked in last, by server address and part id.
/// `None` when the server has none for it.
#[derive(Default)]
pub(crate) struct Service {
    last: Mutex<Option<(String, Option<Arc<Bif>>)>>,
}

/// The preview pictures of what is playing, fetched once; `None` when the server made none.
pub async fn current(app: &AppState) -> Option<Arc<Bif>> {
    let np = app.now_playing().filter(|n| !n.live && !n.local)?;
    let media = np.item.media.iter().find(|m| m.selected).or(np.item.media.first())?;
    // Pictures cover one file; a film in several parts would need them joined.
    let part = media.parts.first().filter(|_| media.parts.len() == 1)?;
    let id = part.id?;
    let server = crate::servers::server_of(app, &np.item).await.ok()?;
    let key = format!("{}#{id}", server.base_url());
    if let Some((_, found)) = app.bif.last.lock().unwrap().as_ref().filter(|(k, _)| *k == key) {
        return found.clone();
    }
    let found = match server.bytes(&format!("/library/parts/{id}/indexes/sd"), &Params::new()).await {
        Ok((bytes, _)) => Bif::parse(bytes).map(Arc::new).map_err(|e| tracing::debug!("preview pictures: {e:#}")).ok(),
        Err(e) => {
            tracing::debug!("no preview pictures: {e}");
            None
        }
    };
    *app.bif.last.lock().unwrap() = Some((key, found.clone()));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(pictures: &[&[u8]], step: u32) -> Vec<u8> {
        let mut b = MAGIC.to_vec();
        for v in [0, pictures.len() as u32, step] {
            b.extend(v.to_le_bytes());
        }
        b.resize(64, 0);
        let mut at = 64 + (pictures.len() + 1) * 8;
        for (i, p) in pictures.iter().enumerate() {
            b.extend((i as u32).to_le_bytes());
            b.extend((at as u32).to_le_bytes());
            at += p.len();
        }
        b.extend(u32::MAX.to_le_bytes());
        b.extend((at as u32).to_le_bytes());
        pictures.iter().for_each(|p| b.extend(*p));
        b
    }

    #[test]
    fn finds_the_picture_of_a_position() {
        let bif = Bif::parse(file(&[b"one", b"second", b"3"], 2000)).unwrap();
        assert_eq!(bif.at(0), (0, &b"one"[..]));
        assert_eq!(bif.at(1999).0, 0);
        assert_eq!(bif.at(2000), (1, &b"second"[..]));
        assert_eq!(bif.at(9_999_999), (2, &b"3"[..]));
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(Bif::parse(b"GIF89a".to_vec()).is_err());
        let good = file(&[b"one", b"two"], 1000);
        assert!(Bif::parse(good[..70].to_vec()).is_err());
        assert!(Bif::parse(good[..good.len() - 1].to_vec()).is_err());
        assert!(Bif::parse(file(&[], 1000)).is_err());
    }
}
