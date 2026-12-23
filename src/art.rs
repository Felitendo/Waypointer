//! Hand pictures ready for the GPU: the hand and the stick cut apart and scaled to about the
//! size they are shown at, their soft shadows, and the thumbnails, in the colour of the ink for
//! the pencil and the cursor glove. Made on worker threads and kept, so a frame never waits for
//! a picture: while a new colour is made, the one before stands in.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use image::RgbaImage;
use rune::Pixels;

use crate::arm;
use crate::hands::{self, Metrics, Picture};

pub struct Art {
    pub metrics: Metrics,
    pub hand: Pixels,
    pub rod: Pixels,
    pub hand_shadow: Pixels,
    pub rod_shadow: Pixels,
    /// The shadow pictures' room around the hand and stick, as a share of the picture's width.
    pub pad: f32,
}

fn pixels(img: &RgbaImage) -> Pixels {
    let p = Pixels::new();
    p.set(img.width(), img.height(), img.as_raw().clone());
    p
}

/// A picture of a pointer: the original's id, and the ink it is painted in, if not its own.
type Look = (String, Option<u32>);

/// The picture of `id`, painted in `tint`.
fn load(id: &str, tint: Option<u32>) -> Option<Picture> {
    let mut picture = Picture::load(id)?;
    if let Some(ink) = tint {
        let wrist = (picture.metrics.wrist * picture.image.height() as f32) as u32;
        hands::tint(&mut picture.image, id, ink, wrist);
    }
    Some(picture)
}

impl Art {
    fn make(id: &str, picture_px: u32, tint: Option<u32>) -> Option<Art> {
        let picture = load(id, tint)?;
        let hand = picture.part(false, picture_px);
        let rod = picture.part(true, picture_px);
        // Shadows are made at a quarter of the size and drawn larger: they are soft anyway.
        let small = |img: &RgbaImage| image::imageops::resize(img, (img.width() / 4).max(1), (img.height() / 4).max(1), image::imageops::FilterType::Triangle);
        let pad = (hand.width() / 4 / 6).max(2);
        let blur = pad as f32 / 2.5;
        let hand_shadow = hands::silhouette(&small(&hand), pad, blur);
        let rod_shadow = hands::silhouette(&small(&rod), pad, blur);
        Some(Art {
            metrics: picture.metrics,
            pad: pad as f32 / (hand.width() / 4).max(1) as f32,
            hand: pixels(&hand),
            rod: pixels(&rod),
            hand_shadow: pixels(&hand_shadow),
            rod_shadow: pixels(&rod_shadow),
        })
    }
}

/// How big to make a pointer's picture for a size, on a screen `height` points tall. Pictures
/// are scaled in steps, so a size change makes a new one only now and then.
pub fn picture_px(id: &str, size: f32, height: f32, scale: f32) -> u32 {
    let (points, step) = if id == hands::PENCIL {
        (arm::PENCIL * size / arm::DEFAULT_SIZE, 8.0)
    } else {
        // The hand is about a third of its picture.
        (size * height / 0.34, 64.0)
    };
    ((points * scale / step).ceil().max(1.0) * step) as u32
}

#[derive(Default)]
pub struct Cache {
    art: Mutex<HashMap<(Look, u32), Arc<Art>>>,
    thumbs: Mutex<HashMap<Look, Pixels>>,
    loading: Mutex<HashSet<String>>,
}

impl Cache {
    /// The art for pointer `id` (an original) at this size in `tint`. While it is made, the
    /// same pointer in another colour stands in, or `None`. `ready` runs on the worker once
    /// it is there.
    pub fn art(self: &Arc<Self>, id: &str, picture_px: u32, tint: Option<u32>, ready: impl FnOnce() + Send + 'static) -> Option<Arc<Art>> {
        let key = ((id.to_string(), tint), picture_px);
        {
            let map = self.art.lock().unwrap();
            if let Some(art) = map.get(&key) {
                return Some(art.clone());
            }
            let job = format!("art:{id}:{tint:?}:{picture_px}");
            if self.loading.lock().unwrap().insert(job.clone()) {
                let cache = self.clone();
                let key = key.clone();
                std::thread::spawn(move || {
                    if let Some(art) = Art::make(&key.0.0, key.1, key.0.1) {
                        let mut map = cache.art.lock().unwrap();
                        // Keep the pointers in use and a few others.
                        if map.len() > 12 {
                            map.clear();
                        }
                        map.insert(key, Arc::new(art));
                    }
                    cache.loading.lock().unwrap().remove(&job);
                    ready();
                });
            }
            map.iter().find(|((look, px), _)| look.0 == id && *px == picture_px).map(|(_, art)| art.clone())
        }
    }

    /// The thumbnail of pointer `id` (an original) in `tint`. One that is missing is made in
    /// the background, and `ready` runs then; meanwhile another colour of it stands in.
    pub fn thumb(self: &Arc<Self>, id: &str, tint: Option<u32>, ready: impl Fn() + Send + 'static) -> Option<Pixels> {
        let look = (id.to_string(), tint);
        let thumbs = self.thumbs.lock().unwrap();
        if let Some(p) = thumbs.get(&look) {
            return Some(p.clone());
        }
        self.load_thumbs(vec![look], ready);
        thumbs.iter().find(|(l, _)| l.0 == id).map(|(_, p)| p.clone())
    }

    pub fn forget(&self, id: &str) {
        self.thumbs.lock().unwrap().retain(|k, _| k.0 != id);
        self.art.lock().unwrap().retain(|k, _| k.0.0 != id);
    }

    /// Makes the thumbnails that are missing, from the disk cache where it can.
    pub fn load_thumbs(self: &Arc<Self>, looks: Vec<Look>, ready: impl Fn() + Send + 'static) {
        let looks: Vec<Look> = looks.into_iter().filter(|l| self.loading.lock().unwrap().insert(format!("thumb:{l:?}"))).collect();
        if looks.is_empty() {
            return;
        }
        let cache = self.clone();
        std::thread::spawn(move || {
            for look in looks {
                let have = cache.thumbs.lock().unwrap().contains_key(&look);
                if !have && let Some(img) = thumb_image(&look.0, look.1) {
                    cache.thumbs.lock().unwrap().insert(look.clone(), pixels(&img));
                }
                cache.loading.lock().unwrap().remove(&format!("thumb:{look:?}"));
            }
            ready();
        });
    }
}

fn thumb_cache_path(id: &str) -> Option<PathBuf> {
    let source = hands::picture_path(id)?;
    let meta = std::fs::metadata(&source).ok()?;
    let stamp = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some(dirs::cache_dir()?.join(format!("waypointer/thumbs/{id}-{stamp}-{}.png", meta.len())))
}

fn thumb_image(id: &str, tint: Option<u32>) -> Option<RgbaImage> {
    if tint.is_some() {
        return Some(load(id, tint)?.thumbnail(128));
    }
    let cached = thumb_cache_path(id);
    if let Some(path) = &cached
        && let Ok(img) = image::open(path)
    {
        return Some(img.to_rgba8());
    }
    let img = Picture::load(id)?.thumbnail(128);
    if let Some(path) = cached {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = img.save(path);
    }
    Some(img)
}
