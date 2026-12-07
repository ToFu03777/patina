//! Vorschaubilder: Bilder werden selbst dekodiert, PDFs über pdftoppm, Videos über ffmpegthumbnailer.
//! Ergebnisse landen in ~/.cache/patina/thumbs; im Speicher bleiben höchstens MAX_TEX Texturen.
use crate::{fsops, fsops::Entry, store};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Condvar, Mutex},
    thread,
    time::SystemTime,
};

const SIZE: u32 = 192;
const MAX_TEX: usize = 800;

#[derive(Clone, Copy)]
enum Kind {
    Image,
    Pdf,
    Svg,
    Video,
}

fn kind(ext: &str) -> Option<Kind> {
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico" => Some(Kind::Image),
        "pdf" => Some(Kind::Pdf),
        "svg" => Some(Kind::Svg),
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "m4v" => Some(Kind::Video),
        _ => None,
    }
}

enum Slot {
    Pending,
    Failed,
    Ready(TextureHandle),
}

struct Item {
    slot: Slot,
    mtime: Option<SystemTime>,
    used: u64,
}

type Queue = Arc<(Mutex<Vec<(PathBuf, Kind)>>, Condvar)>;

pub struct Thumbs {
    q: Queue,
    rx: mpsc::Receiver<(PathBuf, Option<ColorImage>)>,
    items: HashMap<PathBuf, Item>,
    wanted: HashSet<PathBuf>,
    frame: u64,
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Self {
        let q: Queue = Default::default();
        let (tx, rx) = mpsc::channel();
        let n = thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 6);
        for _ in 0..n {
            let (q, tx, ctx) = (q.clone(), tx.clone(), ctx.clone());
            thread::spawn(move || loop {
                let (p, k) = {
                    let (m, cv) = &*q;
                    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        // LIFO: zuletzt angeforderte (= gerade sichtbare) zuerst
                        if let Some(x) = g.pop() {
                            break x;
                        }
                        g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                    }
                };
                let img = std::panic::catch_unwind(|| make(&p, k, SIZE, "thumbs")).ok().flatten();
                if tx.send((p, img)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Thumbs { q, rx, items: HashMap::new(), wanted: HashSet::new(), frame: 0 }
    }

    /// Vorschaubild für einen sichtbaren Eintrag; fordert es bei Bedarf im Hintergrund an.
    pub fn get(&mut self, e: &Entry) -> Option<TextureHandle> {
        let k = kind(e.ext())?;
        self.wanted.insert(e.path.clone());
        match self.items.get_mut(&e.path) {
            Some(it) if it.mtime == e.modified => {
                it.used = self.frame;
                match &it.slot {
                    Slot::Ready(t) => Some(t.clone()),
                    _ => None,
                }
            }
            _ => {
                self.items.insert(e.path.clone(), Item { slot: Slot::Pending, mtime: e.modified, used: self.frame });
                let (m, cv) = &*self.q;
                m.lock().unwrap_or_else(|e| e.into_inner()).push((e.path.clone(), k));
                cv.notify_one();
                None
            }
        }
    }

    /// Einmal pro Frame vor dem Zeichnen aufrufen.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((p, img)) = self.rx.try_recv() {
            if let Some(it) = self.items.get_mut(&p) {
                it.slot = match img {
                    Some(ci) => Slot::Ready(ctx.load_texture(p.to_string_lossy(), ci, TextureOptions::LINEAR)),
                    None => Slot::Failed,
                };
            }
        }
        // Anfragen für nicht mehr sichtbare Einträge verwerfen (schnelles Scrollen)
        {
            let mut g = self.q.0.lock().unwrap_or_else(|e| e.into_inner());
            g.retain(|(p, _)| {
                let keep = self.wanted.contains(p);
                if !keep {
                    self.items.remove(p);
                }
                keep
            });
        }
        self.wanted.clear();
        if self.items.len() > MAX_TEX {
            let mut old: Vec<(u64, PathBuf)> = self
                .items
                .iter()
                .filter(|(_, i)| !matches!(i.slot, Slot::Pending))
                .map(|(p, i)| (i.used, p.clone()))
                .collect();
            old.sort();
            let n = self.items.len() - MAX_TEX * 3 / 4;
            for (_, p) in old.into_iter().take(n) {
                self.items.remove(&p);
            }
        }
        self.frame += 1;
    }
}

/// Großes Vorschaubild (Vorschau-Leiste, Schnellansicht) für Bilder, PDFs und Videos
pub fn preview(p: &Path) -> Option<ColorImage> {
    let name = p.file_name()?.to_string_lossy().to_lowercase();
    make(p, kind(name.rsplit_once('.')?.1)?, 1024, "preview")
}

fn make(p: &Path, k: Kind, size: u32, cache: &str) -> Option<ColorImage> {
    let m = fs::metadata(p).ok()?;
    let cached = store::cache_path(cache, p, &m, "png");
    let render = (size * 2).to_string();
    if let Ok(img) = image::open(&cached) {
        return Some(color(img));
    }
    let img = match k {
        Kind::Image => {
            if m.len() > 100 << 20 {
                return None;
            }
            let mut r = image::ImageReader::open(p).ok()?.with_guessed_format().ok()?;
            // Schutz gegen "Dekompressionsbomben": kleine Datei, riesige Abmessungen
            let mut lim = image::Limits::default();
            lim.max_image_width = Some(16_384);
            lim.max_image_height = Some(16_384);
            lim.max_alloc = Some(256 << 20);
            r.limits(lim);
            let mut dec = r.into_decoder().ok()?;
            let orient = image::ImageDecoder::orientation(&mut dec).ok();
            let mut img = image::DynamicImage::from_decoder(dec).ok()?;
            if let Some(o) = orient {
                img.apply_orientation(o); // Handyfotos richtig herum
            }
            img
        }
        Kind::Pdf => {
            let prefix = cached.with_extension("");
            let mut cmd = fsops::sandboxed("pdftoppm", p, cached.parent()?);
            cmd.args(["-png", "-singlefile", "-f", "1", "-l", "1", "-scale-to"]).arg(&render).arg(p).arg(&prefix);
            fsops::run_timeout(&mut cmd, 20).ok()?;
            image::open(&cached).ok()?
        }
        Kind::Svg => {
            let mut cmd = fsops::sandboxed("rsvg-convert", p, cached.parent()?);
            cmd.args(["-a", "-w", &render, "-h", &render, "-o"]).arg(&cached).arg(p);
            fsops::run_timeout(&mut cmd, 20).ok()?;
            image::open(&cached).ok()?
        }
        Kind::Video => {
            let mut cmd = fsops::sandboxed("ffmpegthumbnailer", p, cached.parent()?);
            cmd.arg("-i").arg(p).arg("-o").arg(&cached).arg("-s").arg(&render).args(["-c", "png"]);
            fsops::run_timeout(&mut cmd, 30).ok()?;
            image::open(&cached).ok()?
        }
    };
    let t = img.thumbnail(size, size);
    let _ = t.to_rgba8().save(&cached);
    Some(color(t))
}

fn color(img: image::DynamicImage) -> ColorImage {
    let rgba = img.to_rgba8();
    ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
}
