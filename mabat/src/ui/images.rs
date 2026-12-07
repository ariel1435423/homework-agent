//! Thumbnails: downloaded on demand, shrunk to the size it is shown at, kept in a
//! small least-recently-used texture cache so memory stays flat.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use tokio::sync::Notify;

/// Upper bound for decoded thumbnails held in memory.
const BUDGET_BYTES: usize = 40 * 1024 * 1024;
/// Requests waiting for a download slot; older ones are dropped (the row probably
/// scrolled out of view) and asked for again if still needed.
const MAX_WAITING: usize = 48;
const WORKERS: usize = 4;

/// Thumbnails are shrunk to at most this many pixels on the long side.
const MAX_PX: u32 = 320;

type Key = String;

enum Slot {
    Loading,
    Ready { texture: TextureHandle, bytes: usize, last_used: u64 },
    Failed,
}

enum Loaded {
    Image(ColorImage),
    Failed,
}

struct Waiting {
    jobs: Mutex<Vec<Key>>,
    wake: Notify,
}

pub struct Images {
    ctx: egui::Context,
    slots: HashMap<Key, Slot>,
    used_bytes: usize,
    frame: u64,
    waiting: Arc<Waiting>,
    done_rx: mpsc::Receiver<(Key, Loaded)>,
}

impl Images {
    pub fn new(ctx: egui::Context, runtime: &tokio::runtime::Handle) -> Self {
        let waiting = Arc::new(Waiting {
            jobs: Mutex::new(Vec::new()),
            wake: Notify::new(),
        });
        let (done_tx, done_rx) = mpsc::channel();
        let http = reqwest::Client::builder()
            .user_agent(concat!("Mabat/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        for _ in 0..WORKERS {
            let (waiting, done_tx, http, ctx) =
                (waiting.clone(), done_tx.clone(), http.clone(), ctx.clone());
            runtime.spawn(async move {
                loop {
                    // Newest request first: that is what the user is looking at.
                    let job = waiting.jobs.lock().ok().and_then(|mut j| j.pop());
                    let Some(key) = job else {
                        waiting.wake.notified().await;
                        continue;
                    };
                    let loaded = match fetch(&http, &key, MAX_PX).await {
                        Some(image) => Loaded::Image(image),
                        None => Loaded::Failed,
                    };
                    if done_tx.send((key, loaded)).is_err() {
                        return; // the UI is gone
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self {
            ctx,
            slots: HashMap::new(),
            used_bytes: 0,
            frame: 0,
            waiting,
            done_rx,
        }
    }

    /// Call once per frame.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        while let Ok((key, loaded)) = self.done_rx.try_recv() {
            match loaded {
                Loaded::Image(image) => {
                    let bytes = image.width() * image.height() * 4;
                    let texture = self
                        .ctx
                        .load_texture(key.as_str(), image, TextureOptions::LINEAR);
                    self.used_bytes += bytes;
                    self.slots.insert(
                        key,
                        Slot::Ready {
                            texture,
                            bytes,
                            last_used: self.frame,
                        },
                    );
                }
                Loaded::Failed => {
                    self.slots.insert(key, Slot::Failed);
                }
            }
        }
        if self.used_bytes > BUDGET_BYTES {
            self.evict();
        }
    }

    fn evict(&mut self) {
        let mut ready: Vec<(Key, u64, usize)> = self
            .slots
            .iter()
            .filter_map(|(k, s)| match s {
                Slot::Ready { last_used, bytes, .. } => Some((k.clone(), *last_used, *bytes)),
                _ => None,
            })
            .collect();
        ready.sort_by_key(|(_, last_used, _)| *last_used);
        for (key, last_used, bytes) in ready {
            // Free down to 75% of the budget, never touching what is on screen now.
            if self.used_bytes <= BUDGET_BYTES / 4 * 3 || last_used + 2 >= self.frame {
                break;
            }
            self.slots.remove(&key);
            self.used_bytes -= bytes;
        }
    }

    /// The texture for `url`, or `None` while it is still on its way.
    pub fn get(&mut self, url: &str) -> Option<egui::TextureId> {
        let key = url.to_string();
        match self.slots.get_mut(&key) {
            Some(Slot::Ready { texture, last_used, .. }) => {
                *last_used = self.frame;
                Some(texture.id())
            }
            Some(_) => None,
            None => {
                self.slots.insert(key.clone(), Slot::Loading);
                if let Ok(mut jobs) = self.waiting.jobs.lock() {
                    jobs.push(key);
                    if jobs.len() > MAX_WAITING {
                        let dropped = jobs.remove(0);
                        // Forget it so it is requested again when visible.
                        self.slots.remove(&dropped);
                    }
                }
                self.waiting.wake.notify_one();
                None
            }
        }
    }
}

async fn fetch(http: &reqwest::Client, url: &str, max_px: u32) -> Option<ColorImage> {
    let failed = |why: String| {
        log::debug!("picture {url}: {why}");
        None
    };
    let resp = match http.get(url).send().await {
        Ok(resp) if resp.status().is_success() => resp,
        Ok(resp) => return failed(format!("HTTP {}", resp.status().as_u16())),
        Err(e) => return failed(e.to_string()),
    };
    let bytes = match resp.bytes().await {
        Ok(bytes) => bytes,
        Err(e) => return failed(e.to_string()),
    };
    // Thumbnails are small, so decoding takes a few milliseconds.
    let decoded = match image::load_from_memory(&bytes) {
        Ok(decoded) => decoded,
        Err(e) => return failed(e.to_string()),
    };
    let small = if decoded.width() > max_px || decoded.height() > max_px {
        decoded.thumbnail(max_px, max_px)
    } else {
        decoded
    };
    let rgba = small.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}
