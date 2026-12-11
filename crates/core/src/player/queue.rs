//! Building the play queue for a request: the Plex play queue, or the items of a show or album.

#[allow(unused_imports)]
use super::*;

pub(super) struct Queue {
    pub(super) items: Vec<Metadata>,
    pub(super) start: usize,
    pub(super) kind: &'static str,
    pub(super) id: Option<i64>,
}

pub(super) fn queue_kind(item: &Metadata) -> &'static str {
    match item.kind() {
        "track" | "album" | "artist" => "audio",
        "photo" | "photoalbum" => "photo",
        "playlist" => match item.playlist_type.as_deref() {
            Some("audio") => "audio",
            Some("photo") => "photo",
            _ => "video",
        },
        _ => "video",
    }
}

pub(super) async fn build_queue(server: &PlexServer, req: &PlayRequest, settings: &PlayerSettings) -> Result<Queue> {
    let item = &req.item;
    if req.live {
        return Ok(Queue { items: vec![item.clone()], start: 0, kind: "video", id: None });
    }
    let rk = item.rating_key().to_string();
    let kind = queue_kind(item);
    let mut pq = PlayQueueRequest { kind: kind.into(), shuffle: req.shuffle, ..Default::default() };
    if !req.selection.is_empty() {
        let keys: Vec<&str> = req.selection.iter().map(|m| m.rating_key()).collect();
        pq.uri = Some(server.item_uri(&keys));
    } else if req.radio {
        let station = server.station(&rk).await.ok().flatten().and_then(|s| s.key);
        match station {
            Some(key) => pq.uri = Some(server.library_uri(&key)),
            None => {
                // No sonic analysis: shuffle the artist instead.
                let artist = match item.kind() {
                    "track" => item.grandparent_rating_key.clone(),
                    "album" => item.parent_rating_key.clone(),
                    _ => Some(rk.clone()),
                };
                pq.uri = Some(server.item_uri(&[artist.as_deref().unwrap_or(&rk)]));
                pq.shuffle = true;
            }
        }
        pq.kind = "audio".into();
    } else {
        match item.kind() {
            "playlist" => pq.playlist_id = Some(rk.clone()),
            "collection" => {
                let children = server.collection_items(&rk).await?.metadata;
                let keys: Vec<&str> = children.iter().map(|m| m.rating_key()).collect();
                pq.uri = Some(server.item_uri(&keys));
            }
            "show" | "season" | "artist" | "album" => {
                pq.uri = Some(server.item_uri(&[&rk]));
                if !req.shuffle {
                    pq.key = item.on_deck_item().and_then(|m| m.key.clone());
                }
            }
            _ => {
                pq.uri = Some(server.item_uri(&[&rk]));
                pq.key = item.key.clone();
                pq.continuous = item.kind() == "episode" && settings.continuous;
            }
        }
    }

    match server.create_play_queue(&pq).await {
        Ok(mc) if !mc.metadata.is_empty() => {
            // An explicit selection starts at the requested item; otherwise Plex says where.
            let requested = (!req.selection.is_empty() && item.rating_key.is_some())
                .then(|| mc.metadata.iter().position(|m| m.rating_key == item.rating_key))
                .flatten();
            let start = requested
                .or_else(|| {
                    mc.metadata
                        .iter()
                        .position(|m| m.play_queue_item_id.is_some() && m.play_queue_item_id == mc.play_queue_selected_item_id)
                })
                .unwrap_or(0);
            Ok(Queue { items: mc.metadata, start, kind, id: mc.play_queue_id })
        }
        Ok(_) | Err(_) if !req.selection.is_empty() => {
            let mut items = Vec::new();
            for item in &req.selection { items.extend(leaves(server, item).await?); }
            if items.is_empty() { return Err(anyhow!("nothing to play")); }
            Ok(Queue { items, start: 0, kind, id: None })
        },
        Ok(_) | Err(_) if item.is_playable() => Ok(Queue { items: vec![item.clone()], start: 0, kind, id: None }),
        Ok(_) => Err(anyhow!("nothing to play")),
        Err(e) => Err(e).context("creating play queue"),
    }
}

/// The playable items of an item: itself, or everything below a container.
pub(super) async fn leaves(server: &PlexServer, item: &Metadata) -> Result<Vec<Metadata>> {
    if item.is_playable() {
        return Ok(vec![item.clone()]);
    }
    let rk = item.rating_key();
    let children = match item.kind() {
        "playlist" => server.playlist_items(rk, 0, 5000).await?.metadata,
        "collection" => server.collection_items(rk).await?.metadata,
        _ => return Ok(server.all_leaves(rk).await?.metadata),
    };
    let mut out = Vec::new();
    for child in children {
        if child.is_playable() {
            out.push(child);
        } else {
            out.extend(server.all_leaves(child.rating_key()).await?.metadata);
        }
    }
    Ok(out)
}
