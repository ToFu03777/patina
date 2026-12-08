#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#[macro_use]
mod i18n;
mod dnd;
mod index;
mod apps;
mod devices;
mod docs;
mod fsops;
mod icons;
mod search;
mod store;
mod thumbs;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, Event, FontId, Key, Layout, Modifiers, PointerButton, Rect,
    Response, RichText, Sense, Stroke, Ui, Vec2,
};
use fsops::Entry;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{atomic::Ordering::Relaxed, mpsc, Arc},
    thread,
    time::{Duration, Instant, SystemTime},
};
use store::{Action, Config, DirView, SortKey, Tag, Tags, View};

thread_local! {
    static PAL: Cell<store::Palette> = Cell::new(store::Theme::Graphit.palette());
}

/// aktuelle Farben (aus den Einstellungen, siehe `apply_theme`)
fn pal() -> store::Palette {
    PAL.with(Cell::get)
}

/// Hover-/Zebra-Tönung, die auf hellem und dunklem Grund sichtbar ist
fn tint(a: u8) -> Color32 {
    if pal().dark {
        Color32::from_white_alpha(a)
    } else {
        Color32::from_black_alpha(a + a / 2)
    }
}
// Gestaltungsstufen: nur diese Werte verwenden
/// Schrift: klein (Spaltenköpfe, Hinweise), normal, Titel, groß
const T_SMALL: f32 = 11.0;
const T_BODY: f32 = 13.0;
const T_TITLE: f32 = 15.0;
const T_BIG: f32 = 20.0;
/// Ecken: klein (Abzeichen), normal (Knöpfe, Zeilen), groß (Kacheln, Fenster)
const R_SMALL: CornerRadius = CornerRadius::same(4);
const R: CornerRadius = CornerRadius::same(6);
const R_LARGE: CornerRadius = CornerRadius::same(10);
/// Knöpfe in Werkzeug- und Seitenleiste
const BTN: Vec2 = vec2(30.0, 28.0);
/// Symbolgröße in Knöpfen
const ICON: f32 = 16.0;

/// Text mit Phosphor-Symbol davor (das Symbol kommt über die Ersatzschrift)
fn ic(icon: &str, text: &str) -> String {
    if icon.is_empty() {
        text.to_string()
    } else {
        format!("{icon}  {text}")
    }
}

/// Schrift für gefüllte Symbole (Dateien und Ordner)
fn fill_font(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("ph-fill".into()))
}

const TILE: Vec2 = vec2(124.0, 124.0);
const COL_SIZE: f32 = 90.0;
const COL_TYPE: f32 = 90.0;
const COL_DATE: f32 = 140.0;

fn main() -> eframe::Result {
    // shortcut: winit 0.30 nimmt unter Wayland keine Dateien aus anderen Programmen an → XWayland nutzen
    // (bei Skalierung ≠ 1 etwas unschärfer). PATINA_WAYLAND=1 erzwingt Wayland.
    if std::env::var_os("DISPLAY").is_some() && std::env::var_os("PATINA_WAYLAND").is_none() {
        if let Some(w) = std::env::var_os("WAYLAND_DISPLAY") {
            std::env::set_var("PATINA_WAYLAND_DISPLAY", w); // für Terminals, die wir starten
        }
        std::env::remove_var("WAYLAND_DISPLAY");
    }
    store::migrate();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/patina-logo/png/patina-256.png"))
        .expect("eingebettetes Icon");
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([700.0, 400.0])
            .with_title("Patina")
            .with_decorations(false) // eigene Titelleiste: die Werkzeugleiste trägt die Fensterknöpfe
            .with_transparent(true) // für die abgerundeten Fensterecken
            .with_app_id("patina")
            .with_icon(icon),
        // Strg+C/X/V als Tasten bekommen: egui meldet Strg+V sonst nur, wenn Text in der Zwischenablage liegt
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native("Patina", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[derive(Clone, PartialEq)]
enum Place {
    Dir(PathBuf),
    Tag(Tag),
    /// zuletzt benutzte Dateien (recently-used.xbel)
    Recent,
}

#[derive(Clone, Copy, PartialEq)]
enum Cat {
    Alle,
    Ordner,
    Bilder,
    Dokumente,
    Audio,
    Video,
    Archive,
    Code,
    Sonstige,
}

const CATS: [(Cat, &str); 8] = [
    (Cat::Alle, ""),
    (Cat::Ordner, icons::FOLDER),
    (Cat::Bilder, icons::IMAGE),
    (Cat::Dokumente, icons::FILE_TEXT),
    (Cat::Audio, icons::MUSIC_NOTE),
    (Cat::Video, icons::FILM_STRIP),
    (Cat::Archive, icons::FILE_ZIP),
    (Cat::Code, icons::FILE_CODE),
];

fn cat_name(c: Cat) -> &'static str {
    match c {
        Cat::Alle => tr!("Alle", "All"),
        Cat::Ordner => tr!("Ordner", "Folders"),
        Cat::Bilder => tr!("Bilder", "Images"),
        Cat::Dokumente => tr!("Dokumente", "Documents"),
        Cat::Audio => "Audio",
        Cat::Video => "Video",
        Cat::Archive => tr!("Archive", "Archives"),
        Cat::Code => "Code",
        Cat::Sonstige => tr!("Sonstige", "Other"),
    }
}

fn cat_of(e: &Entry) -> Cat {
    if e.is_dir {
        return Cat::Ordner;
    }
    match e.ext() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "heic" | "tif" | "tiff" | "ico" | "raw" | "avif" => {
            Cat::Bilder
        }
        "pdf" | "doc" | "docx" | "odt" | "txt" | "md" | "rtf" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp"
        | "csv" | "epub" => Cat::Dokumente,
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "opus" | "aac" => Cat::Audio,
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "m4v" => Cat::Video,
        "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "7z" | "rar" | "zst" => Cat::Archive,
        "rs" | "py" | "js" | "ts" | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "sh" | "c" | "cpp" | "h"
        | "java" | "go" | "php" | "sql" | "xml" | "lua" | "gd" => Cat::Code,
        _ => Cat::Sonstige,
    }
}

/// Dateisymbol (gefüllt, mit `fill_font` zeichnen) und seine Farbe – Farben wie bei den Dateitypen in Dolphin/Breeze
fn icon(e: &Entry) -> (&'static str, Color32) {
    use icons::*;
    match cat_of(e) {
        Cat::Ordner => (FOLDER, Color32::from_rgb(61, 174, 233)),
        Cat::Bilder => (IMAGE, Color32::from_rgb(39, 174, 96)),
        Cat::Dokumente => (FILE_TEXT, pal().dim),
        Cat::Audio => (MUSIC_NOTE, Color32::from_rgb(233, 84, 140)),
        Cat::Video => (FILM_STRIP, Color32::from_rgb(155, 89, 182)),
        Cat::Archive => (FILE_ZIP, Color32::from_rgb(243, 156, 18)),
        Cat::Code => (FILE_CODE, Color32::from_rgb(41, 128, 185)),
        _ => (FILE, pal().dim),
    }
}

fn fmt_size(b: u64) -> String {
    let f = b as f64;
    let s = match b {
        0..1024 => return format!("{b} B"),
        ..1_048_576 => format!("{:.1} KB", f / 1024.0),
        ..1_073_741_824 => format!("{:.1} MB", f / 1_048_576.0),
        ..1_099_511_627_776 => format!("{:.1} GB", f / 1_073_741_824.0),
        _ => format!("{:.1} TB", f / 1_099_511_627_776.0),
    };
    if i18n::en() {
        s
    } else {
        s.replace('.', ",")
    }
}

/// Unix-Rechte als "rwxr-x---"
fn mode_str(m: u32) -> String {
    (0..9).map(|i| if m & (0o400 >> i) != 0 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect()
}

fn fmt_time(t: Option<SystemTime>) -> String {
    let Some(secs) = t.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()) else { return String::new() };
    let secs = secs.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: gültige Zeiger auf lokale Variablen; localtime_r ist threadsicher
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return String::new();
    }
    let (y, mo, d, h, mi) = (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min);
    if i18n::en() {
        format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}") // ISO: eindeutig für alle englischsprachigen Länder
    } else {
        format!("{d:02}.{mo:02}.{y} {h:02}:{mi:02}")
    }
}

enum Msg {
    /// (Generation, Inhalt, Änderungszeit des Ordners)
    Listed(u64, Result<Vec<Entry>, String>, Option<SystemTime>),
    DirMtime(u64, Option<SystemTime>),
    Devices(Vec<devices::Device>, Vec<devices::Device>),
    Servers(Vec<devices::Server>),
    /// Ergebnis von Einhängen/Verbinden; bei Erfolg dorthin wechseln, Adresse ggf. merken
    Mounted(Result<PathBuf, String>, Option<String>),
    Unmounted(Result<(), String>),
    Done(fsops::Done),
    /// Git-Status des Ordners (Generation, Name → Kürzel)
    Git(u64, HashMap<String, String>),
    /// Ordnergröße für die Eigenschaften: (Ordner, Bytes, Dateien, Einträge mit Größe)
    Usage(PathBuf, u64, u64, Vec<(String, u64)>),
    Hash(PathBuf, Result<String, String>),
    Dups(Vec<Vec<PathBuf>>),
    DiskUsage(PathBuf, Vec<(PathBuf, u64, bool)>),
    /// Vorschau fertig geladen: (Datei, Bild, Text, Bildabmessungen)
    Preview(PathBuf, Option<egui::ColorImage>, Option<String>, Option<(u32, u32)>),
    /// Archiv zum Ansehen entpackt: (Ordner mit Inhalt, Archiv)
    Browsed(Result<(PathBuf, PathBuf), String>),
    Rules(fsops::RuleOutcome, bool),
    /// Inhalt der zweiten Ansicht (Generation, Einträge)
    SplitListed(u64, Vec<Entry>),
    Compared(Vec<fsops::Diff>),
    /// Archivansicht verlassen, darin wurde etwas geändert: (Ansichtsordner, Archiv)
    ArchiveChanged(PathBuf, PathBuf),
    Kde(Vec<(String, String)>),
}

enum Act {
    Click(usize, Modifiers),
    Open(PathBuf, bool),
    OpenSel,
    Reveal,
    Go(Place),
    Back,
    Fwd,
    Up,
    Copy,
    Cut,
    Paste,
    Trash,
    Rename,
    NewFolder,
    Pack(&'static str),
    Drop(Vec<PathBuf>, PathBuf, bool),
    NewTab(Option<PathBuf>),
    CloseTab(usize),
    SwitchTab(usize),
    NextTab(isize),
    Unpack,
    Tag(Tag),
    /// neuen Tag anlegen (und den ausgewählten Elementen geben)
    NewTag,
    RenameTag(Tag),
    TagColor(Tag, [u8; 3]),
    DeleteTag(Tag),
    /// endgültig löschen (Umschalt+Entf)
    Delete,
    CopyPath,
    /// Terminal in Ordner; bei `true` mit sudo (Datei: sudoedit, Ordner: Root-Shell)
    Terminal(PathBuf, bool),
    Sort(SortKey),
    SelectAll,
    Deselect,
    Move(isize),
    FocusSearch,
    ToggleHidden,
    Refresh,
    Mount(String),
    Unmount(String),
    Connect(String),
    ConnectDialog(String),
    Settings,
    Undo,
    EmptyTrash,
    Bookmark(PathBuf),
    Unbookmark(usize),
    /// Tippen springt zur passenden Datei
    Type(String),
    ToggleFilter,
    OpenWith(String),
    Mail,
    KdeConnect(String),
    RunAction(usize),
    Properties,
    FindDups,
    /// Speicherbelegung dieses Ordners anzeigen
    Usage(PathBuf),
    /// in die Ablage legen
    Shelve(Vec<PathBuf>),
    /// aus der Ablage nehmen (None = alle)
    Unshelve(Option<PathBuf>),
    /// nach dem Wechseln diese Datei auswählen
    Select(PathBuf),
    /// Auswahl aus dem Papierkorb zurücklegen
    Restore,
    TogglePreview,
    QuickLook,
    /// geteilte Ansicht an/aus (F3)
    ToggleSplit,
    /// die andere Hälfte wird die aktive
    FocusSplit,
    /// in der anderen Hälfte diesen Ordner zeigen
    SplitGo(PathBuf),
    SplitUp,
    /// beide Hälften vergleichen
    Compare,
    /// geändertes Archiv zurückschreiben
    Repack,
}

/// Drag-&-Drop-Inhalt innerhalb des Programms
struct DragPaths(Vec<PathBuf>);

/// Zustand eines nicht aktiven Tabs (der aktive Tab lebt direkt in App)
#[derive(Clone)]
struct TabSaved {
    place: Place,
    back: Vec<Place>,
    fwd: Vec<Place>,
    sel: HashSet<PathBuf>,
    cat: Cat,
    tag_filter: Option<Tag>,
    query: String,
}

impl TabSaved {
    fn new(place: Place) -> Self {
        TabSaved {
            place,
            back: vec![],
            fwd: vec![],
            sel: HashSet::new(),
            cat: Cat::Alle,
            tag_filter: None,
            query: String::new(),
        }
    }
}

fn place_title(p: &Place) -> String {
    match p {
        Place::Dir(d) => d.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned()),
        Place::Tag(t) => format!("{} {t}", icons::TAG),
        Place::Recent => tr!("Zuletzt benutzt", "Recent").into(),
    }
}

enum DialogKind {
    Rename(PathBuf),
    NewFolder(PathBuf),
    NewTag(Vec<PathBuf>),
    RenameTag(Tag),
    // Rückfragen ohne Textfeld
    Trash(Vec<PathBuf>),
    Delete(Vec<PathBuf>),
    DeleteTag(Tag),
    Connect,
    /// Einfügen mit Namen, die es im Ziel schon gibt: (Quellen, Ziel, verschieben, Anzahl Konflikte)
    Conflict(Vec<PathBuf>, PathBuf, bool, usize),
    /// geändertes Archiv speichern? (Ansichtsordner, Archiv, danach Patina schließen)
    SaveArchive(PathBuf, PathBuf, bool),
}

/// Eigenschaften-Fenster
struct Props {
    path: PathBuf,
    is_dir: bool,
    mode: u32,
    owner: String,
    link: Option<PathBuf>,
    /// Ordner: (Bytes, Dateien, größte Einträge); None = wird berechnet
    usage: Option<(u64, u64, Vec<(String, u64)>)>,
    hash: Option<Result<String, String>>,
    hashing: bool,
    compare: String,
}

/// Massen-Umbenennen
struct Bulk {
    paths: Vec<PathBuf>,
    find: String,
    replace: String,
    pattern: String,
    start: usize,
}

/// Speicherbelegung: Einträge eines Ordners nach Größe; None = wird berechnet
struct Usage {
    dir: PathBuf,
    items: Option<Vec<(PathBuf, u64, bool)>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Usage {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed); // Fenster zu oder anderer Ordner: alte Rechnung abbrechen
    }
}

/// Duplikat-Suche: None = läuft noch
struct Dups {
    groups: Option<Vec<Vec<PathBuf>>>,
    marked: HashSet<PathBuf>,
}

/// Inhalt der Vorschau für die ausgewählte Datei (Bild/Text lädt im Hintergrund)
struct Preview {
    path: PathBuf,
    mtime: Option<SystemTime>,
    img: Option<egui::TextureHandle>,
    text: Option<String>,
    dims: Option<(u32, u32)>,
    mode: Option<u32>,
    loading: bool,
}

/// zweite Hälfte der geteilten Ansicht; die aktive Hälfte lebt direkt in App
struct Split {
    tab: TabSaved,
    entries: Vec<Entry>,
    gen: u64,
    /// steht links (sonst rechts) der aktiven Hälfte
    left: bool,
}

/// Ordnervergleich zwischen den Hälften (links/rechts wie auf dem Bildschirm)
struct Cmp {
    a: PathBuf,
    b: PathBuf,
    /// None = läuft noch
    diffs: Option<Vec<fsops::Diff>>,
    /// abgewählte Einträge (rel. Pfade)
    off: HashSet<PathBuf>,
}

struct Dialog {
    kind: DialogKind,
    text: String,
    focus: bool,
}

struct App {
    ctx: egui::Context,
    cfg: Config,
    tags: Tags,
    places: Vec<(&'static str, String, PathBuf)>,
    place: Place,
    back: Vec<Place>,
    fwd: Vec<Place>,
    entries: Vec<Entry>,
    visible: Vec<usize>,
    dirty: bool,
    sel: HashSet<PathBuf>,
    anchor: Option<usize>,
    cat: Cat,
    tag_filter: Option<Tag>,
    query: String,
    search: Option<search::Search>,
    hits: Vec<Entry>,
    query_changed: Option<Instant>,
    clipboard: Vec<PathBuf>,
    cut: bool,
    /// System-Zwischenablage (Dateien mit anderen Programmen austauschen); erst bei Bedarf geöffnet
    sysclip: Option<arboard::Clipboard>,
    /// Strg+Z: zuletzt ausgeführte Operation oben
    undo: Vec<fsops::Undo>,
    /// laufende Kopien (Fortschritt, Abbrechen)
    ops: Vec<Arc<fsops::Progress>>,
    preview: Option<Preview>,
    /// Schnellansicht (Leertaste)
    quick: bool,
    /// Ansicht des aktuellen Ordners (gemerkt je Ordner, sonst die zuletzt gewählte)
    look: DirView,
    /// Filterleiste (Strg+I): nur Namen mit diesem Text
    filter: Option<String>,
    /// bisher getippte Buchstaben fürs Springen und wann zuletzt
    typed: (String, Instant),
    git: HashMap<String, String>,
    props: Option<Props>,
    bulk: Option<Bulk>,
    dups: Option<Dups>,
    usage: Option<Usage>,
    /// Ablage: Dateien zum Weiterziehen geparkt (nur für diese Sitzung)
    shelf: Vec<PathBuf>,
    /// Spaltenansicht: Inhalte der übrigen Spalten, kurz zwischengespeichert
    col_cache: RefCell<HashMap<PathBuf, (Instant, Vec<Entry>)>>,
    split: Option<Split>,
    cmp: Option<Cmp>,
    /// "Öffnen mit"-Programme je Datei, solange das Menü offen ist
    open_with: RefCell<HashMap<PathBuf, Vec<apps::DesktopApp>>>,
    /// KDE-Connect-Geräte (id, Name) mit Abfragezeit
    kde_devices: RefCell<Option<(Instant, Vec<(String, String)>)>>,
    /// angesehene Archive: Ordner im Cache → Archivdatei
    archives: HashMap<PathBuf, PathBuf>,
    /// Archivansicht, in der die aktive Hälfte gerade steht
    arch_root: Option<PathBuf>,
    /// Archive, deren Änderungen verworfen werden sollen (nicht noch mal fragen)
    arch_discard: HashSet<PathBuf>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    gen: u64,
    loading: bool,
    busy: usize,
    status: String,
    dialog: Option<Dialog>,
    path_edit: Option<String>,
    show_rules: bool,
    rules_running: bool,
    last_auto: Instant,
    dir_mtime: Option<SystemTime>,
    last_check: Instant,
    scroll_to: Option<usize>,
    tabs: Vec<TabSaved>,
    active: usize,
    thumbs: RefCell<thumbs::Thumbs>,
    // Werte aus dem letzten Frame (für Tastatur-Navigation)
    scroll: Cell<(f32, f32)>,
    cols: Cell<usize>,
    drives: Vec<devices::Device>,
    netmounts: Vec<devices::Device>,
    found: Vec<devices::Server>,
    dev_scan: Option<Instant>,
    dev_running: bool,
    disc_scan: Option<Instant>,
    mtime_running: bool,
    show_settings: bool,
    /// Zoom, den wir selbst gesetzt haben und der noch nicht angekommen ist
    zoom_expect: Option<f32>,
    /// zuletzt gesetzter Fenstertitel
    win_title: String,
    /// Ziehen in andere Programme (nur unter Wayland)
    dnd: Option<dnd::Dnd>,
    index: index::Shared,
    index_on: Arc<std::sync::atomic::AtomicBool>,
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for p in ["/usr/share/fonts/TTF/Inter-Regular.ttf", "/usr/share/fonts/noto/NotoSans-Regular.ttf"] {
        if let Ok(bytes) = fs::read(p) {
            fonts.font_data.insert("ui".into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
            if let Some(f) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                f.insert(0, "ui".into());
            }
            break;
        }
    }
    // Phosphor: Ersatzschrift für Symbole im normalen Text (Codes im privaten Bereich, stört keinen Text);
    // y-Versatz, weil egui Ersatzschriften auf die Grundlinie des Textes setzt
    let tweak = egui::FontTweak { y_offset_factor: 0.1, ..Default::default() };
    for (name, bytes) in [
        ("ph", &include_bytes!("../assets/fonts/Phosphor.ttf")[..]),
        ("ph-fill", &include_bytes!("../assets/fonts/Phosphor-Fill.ttf")[..]),
    ] {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(bytes).tweak(tweak.clone())));
    }
    if let Some(f) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        let at = f.len().min(1);
        f.insert(at, "ph".into());
    }
    let mut fill = vec!["ph-fill".to_string()];
    fill.extend(fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(egui::FontFamily::Name("ph-fill".into()), fill);
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        for (style, size) in [
            (egui::TextStyle::Small, T_SMALL),
            (egui::TextStyle::Body, T_BODY),
            (egui::TextStyle::Button, T_BODY),
            (egui::TextStyle::Heading, T_BIG),
            (egui::TextStyle::Monospace, T_BODY),
        ] {
            let fam = if style == egui::TextStyle::Monospace { egui::FontFamily::Monospace } else { egui::FontFamily::Proportional };
            s.text_styles.insert(style, FontId::new(size, fam));
        }
    });
}

/// Farbschema, Akzentfarbe und Zoom aus den Einstellungen übernehmen; liefert den gesetzten Zoom
/// (egui übernimmt ihn erst im nächsten Frame).
fn apply_theme(ctx: &egui::Context, cfg: &Config) -> f32 {
    let p = cfg.palette();
    PAL.with(|c| c.set(p));
    ctx.set_theme(if p.dark { egui::Theme::Dark } else { egui::Theme::Light });
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.window;
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.bar;
    v.selection.bg_fill = p.accent.gamma_multiply(0.7);
    v.selection.stroke.color = p.text;
    v.hyperlink_color = p.accent;
    v.window_corner_radius = R_LARGE;
    v.menu_corner_radius = R;
    v.window_stroke = Stroke::new(1.0, p.line);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = R;
        w.fg_stroke.color = p.text;
    }
    v.widgets.noninteractive.bg_stroke.color = p.line;
    v.widgets.inactive.weak_bg_fill = p.widget;
    v.widgets.inactive.bg_fill = p.widget;
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.active.weak_bg_fill = p.accent.gamma_multiply(0.8);
    v.widgets.open.weak_bg_fill = p.hover;
    ctx.set_visuals(v);
    let z = cfg.zoom.clamp(0.7, 2.0);
    ctx.set_zoom_factor(z);
    z
}

fn places() -> Vec<(&'static str, String, PathBuf)> {
    let mut v = Vec::new();
    let named = [
        (icons::HOUSE, tr!("Persönlich", "Home"), dirs::home_dir()),
        (icons::DESKTOP, tr!("Schreibtisch", "Desktop"), dirs::desktop_dir()),
        (icons::FILE_TEXT, tr!("Dokumente", "Documents"), dirs::document_dir()),
        (icons::DOWNLOAD_SIMPLE, tr!("Downloads", "Downloads"), dirs::download_dir()),
        (icons::IMAGE, tr!("Bilder", "Pictures"), dirs::picture_dir()),
        (icons::MUSIC_NOTE, tr!("Musik", "Music"), dirs::audio_dir()),
        (icons::FILM_STRIP, tr!("Videos", "Videos"), dirs::video_dir()),
    ];
    for (i, n, p) in named {
        if let Some(p) = p.filter(|p| p.is_dir()) {
            v.push((i, n.to_string(), p));
        }
    }
    if let Some(t) = fsops::trash_dir().filter(|t| fs::create_dir_all(t).is_ok()) {
        v.push((icons::TRASH, tr!("Papierkorb", "Trash").into(), t));
    }
    v
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let cfg: Config = store::load("config.json");
        i18n::set(&cfg.lang);
        setup_fonts(&cc.egui_ctx);
        let zoom = apply_theme(&cc.egui_ctx, &cfg);
        let (tx, rx) = mpsc::channel();
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let start = std::env::args()
            .nth(1)
            .map(PathBuf::from)
            .or_else(|| Some(store::expand(&cfg.start_dir)).filter(|_| !cfg.start_dir.trim().is_empty()))
            .filter(|p| p.is_dir())
            .unwrap_or(home);
        let index_on = Arc::new(std::sync::atomic::AtomicBool::new(cfg.search_index));
        let mut app = App {
            dnd: dnd::init(cc),
            index: index::spawn(index_on.clone()),
            index_on,
            ctx: cc.egui_ctx.clone(),
            cfg,
            tags: {
                let mut t: Tags = store::load("tags.json");
                t.normalize();
                t
            },
            places: places(),
            tabs: vec![TabSaved::new(Place::Dir(start.clone()))],
            active: 0,
            thumbs: RefCell::new(thumbs::Thumbs::new(&cc.egui_ctx)),
            place: Place::Dir(start),
            back: vec![],
            fwd: vec![],
            entries: vec![],
            visible: vec![],
            dirty: true,
            sel: HashSet::new(),
            anchor: None,
            cat: Cat::Alle,
            tag_filter: None,
            query: String::new(),
            search: None,
            hits: vec![],
            query_changed: None,
            clipboard: vec![],
            sysclip: None,
            undo: vec![],
            ops: vec![],
            preview: None,
            quick: false,
            look: DirView::default(),
            filter: None,
            typed: (String::new(), Instant::now()),
            git: HashMap::new(),
            props: None,
            bulk: None,
            dups: None,
            usage: None,
            shelf: Vec::new(),
            col_cache: RefCell::default(),
            split: None,
            cmp: None,
            open_with: RefCell::new(HashMap::new()),
            kde_devices: RefCell::new(None),
            archives: HashMap::new(),
            arch_root: None,
            arch_discard: HashSet::new(),
            cut: false,
            tx,
            rx,
            gen: 0,
            loading: false,
            busy: 0,
            status: String::new(),
            dialog: None,
            path_edit: None,
            show_rules: false,
            rules_running: false,
            last_auto: Instant::now(),
            dir_mtime: None,
            last_check: Instant::now(),
            scroll_to: None,
            scroll: Cell::new((0.0, 0.0)),
            cols: Cell::new(1),
            drives: vec![],
            netmounts: vec![],
            found: vec![],
            dev_scan: None,
            dev_running: false,
            disc_scan: None,
            mtime_running: false,
            show_settings: false,
            zoom_expect: Some(zoom),
            win_title: String::new(),
        };
        app.load();
        // als Standardprogramm für Archive gestartet: patina datei.zip
        if let Some(f) = std::env::args_os().nth(1).map(PathBuf::from).filter(|p| p.is_file()) {
            app.open(f, false);
        }
        app
    }

    fn sysclip(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.sysclip.is_none() {
            self.sysclip = arboard::Clipboard::new().ok();
        }
        self.sysclip.as_mut()
    }

    fn in_trash(&self) -> bool {
        self.cur_dir().is_some() && self.cur_dir() == fsops::trash_dir()
    }

    /// Einfügen/Ablegen: in den Papierkorb = wegwerfen; bei Namenskonflikten erst fragen
    fn paste_to(&mut self, srcs: Vec<PathBuf>, dir: PathBuf, cut: bool) {
        if Some(&dir) == fsops::trash_dir().as_ref() {
            if cut {
                self.spawn_op(tr!("Papierkorb", "Trash"), move || fsops::trash(srcs));
            } else {
                self.status = tr!("In den Papierkorb kann man nur verschieben", "You can only move things to the trash").into();
            }
            return;
        }
        let n = srcs
            .iter()
            .filter(|s| s.parent() != Some(dir.as_path()) && s.file_name().is_some_and(|f| dir.join(f).symlink_metadata().is_ok()))
            .count();
        if n > 0 {
            let kind = DialogKind::Conflict(srcs, dir, cut, n);
            self.dialog = Some(Dialog { kind, text: String::new(), focus: false });
        } else {
            self.start_paste(srcs, dir, cut, fsops::OnConflict::Rename);
        }
    }

    fn start_paste(&mut self, srcs: Vec<PathBuf>, dir: PathBuf, cut: bool, mode: fsops::OnConflict) {
        let pr = Arc::new(fsops::Progress::default());
        self.ops.push(pr.clone());
        let label = if cut { tr!("Verschieben", "Moving") } else { tr!("Kopieren", "Copy") };
        self.spawn_op(label, move || fsops::paste(srcs, dir, cut, mode, &pr));
    }

    /// Vorschau für die (erste) ausgewählte Datei anfordern, wenn Leiste oder Schnellansicht offen sind
    fn want_preview(&mut self) {
        if !(self.cfg.preview || self.quick) {
            return;
        }
        let Some((p, mtime, dir)) = self.selected().first().map(|e| (e.path.clone(), e.modified, e.is_dir)) else { return };
        if self.preview.as_ref().is_some_and(|v| v.path == p && v.mtime == mtime) {
            return;
        }
        #[cfg(unix)]
        let mode = fs::symlink_metadata(&p).ok().map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()));
        #[cfg(not(unix))]
        let mode = None;
        self.preview = Some(Preview { path: p.clone(), mtime, img: None, text: None, dims: None, mode, loading: !dir });
        if dir {
            return;
        }
        // shortcut: beim schnellen Durchblättern läuft je Datei ein Thread, veraltete Ergebnisse werden verworfen
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let img = thumbs::preview(&p);
            let dims = img.as_ref().and_then(|_| image::image_dimensions(&p).ok());
            let text = img.is_none().then(|| docs::text_of(&p)).flatten().map(|t| t.chars().take(4000).collect());
            let _ = tx.send(Msg::Preview(p, img, text, dims));
            ctx.request_repaint();
        });
    }

    // ---------- Zustand ----------

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn shown(&self) -> &[Entry] {
        if self.searching() {
            &self.hits
        } else {
            &self.entries
        }
    }

    fn cur_dir(&self) -> Option<PathBuf> {
        match &self.place {
            Place::Dir(d) => Some(d.clone()),
            Place::Tag(_) | Place::Recent => None,
        }
    }

    fn selected(&self) -> Vec<&Entry> {
        let list = self.shown();
        // get(): `visible` kann innerhalb eines Frames kurz zur alten Liste gehören
        self.visible.iter().filter_map(|&i| list.get(i)).filter(|e| self.sel.contains(&e.path)).collect()
    }

    fn sel_paths(&self) -> Vec<PathBuf> {
        self.selected().into_iter().map(|e| e.path.clone()).collect()
    }

    fn rebuild(&mut self) {
        self.dirty = false;
        let list = self.shown();
        let mut idx: Vec<usize> = (0..list.len())
            .filter(|&i| {
                let e = &list[i];
                (self.cat == Cat::Alle || cat_of(e) == self.cat)
                    && self.filter.as_ref().is_none_or(|f| e.lname.contains(&f.to_lowercase()))
                    && self.tag_filter.as_ref().is_none_or(|t| self.tags.get(&e.path).contains(t))
            })
            .collect();
        let (k, asc) = (self.look.sort, self.look.asc);
        idx.sort_by(|&a, &b| {
            let (x, y) = (&list[a], &list[b]);
            y.is_dir.cmp(&x.is_dir).then_with(|| {
                let o = match k {
                    SortKey::Name => x.lname.cmp(&y.lname),
                    SortKey::Groesse => x.size.cmp(&y.size),
                    SortKey::Geaendert => x.modified.cmp(&y.modified),
                    SortKey::Typ => x.ext().cmp(y.ext()).then_with(|| x.lname.cmp(&y.lname)),
                };
                if asc {
                    o
                } else {
                    o.reverse()
                }
            })
        });
        self.visible = idx;
    }

    fn go(&mut self, p: Place) {
        if p != self.place {
            let old = std::mem::replace(&mut self.place, p);
            self.back.push(old);
            self.fwd.clear();
        }
        self.enter();
    }

    /// Ansicht ändern: gilt für diesen Ordner und ab jetzt für Ordner ohne eigene Ansicht
    fn set_look(&mut self, l: DirView) {
        self.look = l;
        (self.cfg.view, self.cfg.sort, self.cfg.sort_asc) = (l.view, l.sort, l.asc);
        if let Some(d) = self.cur_dir() {
            self.cfg.views.insert(d.to_string_lossy().into_owned(), l);
        }
        self.save_cfg();
        self.dirty = true;
    }

    fn enter(&mut self) {
        self.filter = None;
        self.git.clear();
        self.sel.clear();
        self.anchor = None;
        self.query.clear();
        self.search = None;
        self.hits.clear();
        self.path_edit = None;
        self.scroll_to = Some(0);
        self.load();
    }

    fn snapshot(&self) -> TabSaved {
        TabSaved {
            place: self.place.clone(),
            back: self.back.clone(),
            fwd: self.fwd.clone(),
            sel: self.sel.clone(),
            cat: self.cat,
            tag_filter: self.tag_filter.clone(),
            query: self.query.clone(),
        }
    }

    fn restore(&mut self, t: TabSaved) {
        (self.place, self.back, self.fwd, self.sel) = (t.place, t.back, t.fwd, t.sel);
        (self.cat, self.tag_filter, self.query) = (t.cat, t.tag_filter, t.query);
        self.anchor = None;
        self.search = None;
        self.hits.clear();
        self.path_edit = None;
        self.query_changed = None;
        self.scroll_to = Some(0);
        self.load();
        if self.searching() {
            self.start_search();
        }
    }

    fn switch_tab(&mut self, i: usize) {
        if i == self.active || i >= self.tabs.len() {
            return;
        }
        self.tabs[self.active] = self.snapshot();
        self.active = i;
        self.restore(self.tabs[i].clone());
    }

    fn load(&mut self) {
        self.check_archive_left();
        self.dirty = true;
        let own = self.cur_dir().and_then(|d| self.cfg.views.get(d.to_string_lossy().as_ref()).copied());
        self.look = own.unwrap_or(DirView { view: self.cfg.view, sort: self.cfg.sort, asc: self.cfg.sort_asc });
        // alles, was das Dateisystem anfasst, im Hintergrund – Netzlaufwerke können hängen
        self.gen += 1;
        self.loading = true;
        let (gen, tx, ctx, hidden) = (self.gen, self.tx.clone(), self.ctx.clone(), self.cfg.show_hidden);
        match self.place.clone() {
            Place::Dir(d) => {
                let (tx2, ctx2, d2) = (tx.clone(), ctx.clone(), d.clone());
                thread::spawn(move || {
                    let _ = tx2.send(Msg::Git(gen, fsops::git_status(&d2)));
                    ctx2.request_repaint();
                });
                thread::spawn(move || {
                    let m = fs::metadata(&d).and_then(|m| m.modified()).ok();
                    let r = fsops::list_dir(&d, hidden).map_err(|e| e.to_string());
                    let _ = tx.send(Msg::Listed(gen, r, m));
                    ctx.request_repaint();
                });
            }
            Place::Recent => {
                thread::spawn(move || {
                    let _ = tx.send(Msg::Listed(gen, Ok(fsops::recent()), None));
                    ctx.request_repaint();
                });
            }
            Place::Tag(t) => {
                let paths = self.tags.with(&t);
                thread::spawn(move || {
                    let v = paths.into_iter().filter(|p| p.symlink_metadata().is_ok()).map(Entry::from_path).collect();
                    let _ = tx.send(Msg::Listed(gen, Ok(v), None));
                    ctx.request_repaint();
                });
            }
        }
    }

    fn refresh(&mut self) {
        self.load_split();
        self.load();
        if self.searching() {
            self.start_search();
        }
    }

    /// Ansichtsordner des Archivs, in dem `p` liegt
    fn archive_of(&self, p: &Place) -> Option<(PathBuf, PathBuf)> {
        let Place::Dir(d) = p else { return None };
        self.archives.iter().find(|(c, _)| d.starts_with(c)).map(|(c, a)| (c.clone(), a.clone()))
    }

    /// Archivansicht verlassen (und nirgends sonst offen)? Dann nachsehen, ob es Ungespeichertes gibt.
    fn check_archive_left(&mut self) {
        let now = self.archive_of(&self.place).map(|(c, _)| c);
        let Some(old) = std::mem::replace(&mut self.arch_root, now.clone()) else { return };
        let elsewhere = self.split.iter().map(|s| &s.tab.place).chain(self.tabs.iter().enumerate().filter(|(i, _)| *i != self.active).map(|(_, t)| &t.place));
        let still = now.as_ref() == Some(&old) || elsewhere.into_iter().any(|p| self.archive_of(p).is_some_and(|(c, _)| c == old));
        let Some(a) = self.archives.get(&old).cloned().filter(|_| !still && !self.arch_discard.contains(&old)) else { return };
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            if fsops::archive_changed(&old, &a) {
                let _ = tx.send(Msg::ArchiveChanged(old, a));
                ctx.request_repaint();
            }
        });
    }

    fn split_dir(&self) -> Option<PathBuf> {
        match &self.split.as_ref()?.tab.place {
            Place::Dir(d) => Some(d.clone()),
            _ => None,
        }
    }

    fn load_split(&mut self) {
        let Some(d) = self.split_dir() else { return };
        let Some(s) = self.split.as_mut() else { return };
        s.gen += 1;
        let (gen, tx, ctx, hidden) = (s.gen, self.tx.clone(), self.ctx.clone(), self.cfg.show_hidden);
        thread::spawn(move || {
            let v = fsops::list_dir(&d, hidden).unwrap_or_default();
            let _ = tx.send(Msg::SplitListed(gen, v));
            ctx.request_repaint();
        });
    }

    fn start_search(&mut self) {
        self.query_changed = None;
        self.hits.clear();
        self.dirty = true;
        let q = self.query.trim().to_string();
        if q.is_empty() {
            self.search = None;
            return;
        }
        let root = self.cur_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("/"));
        self.search = Some(search::start(root, &q, self.cfg.show_hidden, self.index.read().unwrap().clone(), self.ctx.clone()));
    }

    fn spawn_op(&mut self, label: &str, f: impl FnOnce() -> fsops::Done + Send + 'static) {
        self.busy += 1;
        self.status = format!("{label} …");
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let d = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
                .unwrap_or_else(|_| fsops::Done { msg: tr!("⚠ Interner Fehler", "⚠ Internal error").into(), ..Default::default() });
            let _ = tx.send(Msg::Done(d));
            ctx.request_repaint();
        });
    }

    fn run_rules(&mut self, manual: bool) {
        if self.rules_running {
            return;
        }
        self.rules_running = true;
        self.last_auto = Instant::now();
        let (rules, tx, ctx) = (self.cfg.rules.clone(), self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let o = std::panic::catch_unwind(|| fsops::run_rules(&rules)).unwrap_or_default();
            let _ = tx.send(Msg::Rules(o, manual));
            ctx.request_repaint();
        });
    }

    fn save_cfg(&mut self) {
        if let Err(e) = store::save("config.json", &self.cfg) {
            self.status = trf!("⚠ Einstellungen nicht gespeichert: {e}", "⚠ Settings not saved: {e}");
        }
    }

    fn save_tags(&mut self) {
        if let Err(e) = store::save("tags.json", &self.tags) {
            self.status = trf!("⚠ Tags nicht gespeichert: {e}", "⚠ Tags not saved: {e}");
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Listed(g, r, m) if g == self.gen => {
                    self.loading = false;
                    self.dir_mtime = m;
                    match r {
                        Ok(v) => self.entries = v,
                        Err(e) => {
                            self.entries.clear();
                            self.status = format!("⚠ {e}");
                        }
                    }
                    let names: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
                    if !self.searching() {
                        self.sel.retain(|p| names.contains(p));
                    }
                    self.dirty = true;
                }
                Msg::Listed(..) => {}
                Msg::SplitListed(g, mut v) => {
                    if let Some(s) = self.split.as_mut().filter(|s| s.gen == g) {
                        sort_simple(&mut v);
                        s.entries = v;
                    }
                }
                Msg::Compared(v) => {
                    if let Some(c) = self.cmp.as_mut() {
                        c.diffs = Some(v);
                    }
                }
                Msg::DirMtime(g, m) => {
                    self.mtime_running = false;
                    if g == self.gen && !self.loading && m != self.dir_mtime {
                        self.load();
                    }
                }
                Msg::Devices(d, n) => {
                    self.dev_running = false;
                    (self.drives, self.netmounts) = (d, n);
                }
                Msg::Servers(v) => self.found = v,
                Msg::Mounted(r, url) => {
                    self.busy = self.busy.saturating_sub(1);
                    self.dev_scan = None;
                    match r {
                        Ok(p) => {
                            if let Some(u) = url {
                                self.cfg.servers.retain(|s| s != &u);
                                self.cfg.servers.insert(0, u);
                                self.cfg.servers.truncate(8);
                                self.save_cfg();
                            }
                            self.status.clear();
                            self.go(Place::Dir(p));
                        }
                        Err(e) => self.status = format!("⚠ {e}"),
                    }
                }
                Msg::Unmounted(r) => {
                    self.busy = self.busy.saturating_sub(1);
                    self.dev_scan = None;
                    self.status = match r {
                        Ok(()) => tr!("Ausgehängt – das Laufwerk kann entfernt werden", "Unmounted – the drive can be removed").into(),
                        Err(e) => format!("⚠ {e}"),
                    };
                }
                Msg::Git(g, map) if g == self.gen => self.git = map,
                Msg::Git(..) => {}
                Msg::Usage(p, total, files, parts) => {
                    if let Some(pr) = self.props.as_mut().filter(|pr| pr.path == p) {
                        pr.usage = Some((total, files, parts));
                    }
                }
                Msg::Hash(p, r) => {
                    if let Some(pr) = self.props.as_mut().filter(|pr| pr.path == p) {
                        (pr.hash, pr.hashing) = (Some(r), false);
                    }
                }
                Msg::DiskUsage(dir, items) => {
                    if let Some(u) = self.usage.as_mut().filter(|u| u.dir == dir) {
                        u.items = Some(items);
                    }
                }
                Msg::Dups(groups) => {
                    if let Some(d) = self.dups.as_mut() {
                        d.groups = Some(groups);
                    }
                }
                Msg::Preview(p, img, text, dims) => {
                    if let Some(v) = self.preview.as_mut().filter(|v| v.path == p) {
                        v.img = img.map(|i| ctx.load_texture("vorschau", i, egui::TextureOptions::LINEAR));
                        (v.text, v.dims, v.loading) = (text, dims, false);
                    }
                }
                Msg::Browsed(r) => {
                    self.busy = self.busy.saturating_sub(1);
                    match r {
                        Ok((d, a)) => {
                            self.status.clear();
                            self.archives.insert(d.clone(), a);
                            self.go(Place::Dir(d));
                        }
                        Err(e) => self.status = format!("⚠ {e}"),
                    }
                }
                Msg::Done(mut d) => {
                    self.busy = self.busy.saturating_sub(1);
                    if let Some(u) = d.undo.take() {
                        self.undo.push(u);
                        if self.undo.len() > 50 {
                            self.undo.remove(0);
                        }
                    }
                    for (a, b) in &d.moved {
                        self.tags.rename(a, b);
                    }
                    for p in &d.removed {
                        self.tags.forget(p);
                    }
                    if !d.moved.is_empty() || !d.removed.is_empty() {
                        self.save_tags();
                    }
                    self.status = d.msg;
                    self.refresh();
                }
                Msg::ArchiveChanged(c, a) => {
                    // shortcut: läuft gerade ein anderer Dialog, wird nicht gefragt (beim Schließen fragt Patina noch mal)
                    if self.dialog.is_none() {
                        self.dialog = Some(Dialog { kind: DialogKind::SaveArchive(c, a, false), text: String::new(), focus: false });
                    }
                }
                Msg::Kde(v) => *self.kde_devices.borrow_mut() = Some((Instant::now(), v)),
                Msg::Rules(o, manual) => {
                    self.rules_running = false;
                    let mut tagged = 0;
                    for (a, b) in &o.moved {
                        self.tags.rename(a, b);
                    }
                    for (p, t) in &o.tagged {
                        tagged += self.tags.add(p, t.clone()) as usize;
                    }
                    let n = o.moved.len() + o.copied + tagged;
                    if !o.moved.is_empty() || tagged > 0 {
                        self.save_tags();
                    }
                    if n > 0 || manual || !o.errors.is_empty() {
                        self.status = match o.errors.first() {
                            Some(e) => format!("⚠ Automatisierung: {e}"),
                            None if n == 0 => tr!("Automatisierung: keine passenden Dateien", "Automation: no matching files").into(),
                            None => trf!(
                                "Automatisierung: {} verschoben, {} kopiert, {} markiert", "Automation: {} moved, {} copied, {} tagged",
                                o.moved.len(),
                                o.copied,
                                tagged
                            ),
                        };
                    }
                    if n > 0 {
                        self.refresh();
                    }
                }
            }
        }
        if let Some(s) = &self.search {
            let before = self.hits.len();
            while let Ok(e) = s.rx.try_recv() {
                self.hits.push(e);
            }
            self.dirty |= self.hits.len() != before;
        }
        if let Some(t) = self.query_changed {
            if t.elapsed() >= Duration::from_millis(150) {
                self.start_search();
            } else {
                ctx.request_repaint_after(Duration::from_millis(150));
            }
        }
        if self.cfg.auto_rules && self.last_auto.elapsed() >= Duration::from_secs(10) {
            self.run_rules(false);
        }
        // Ordner auf externe Änderungen prüfen (im Hintergrund)
        if self.last_check.elapsed() >= Duration::from_secs(2) && !self.mtime_running && !self.loading {
            self.last_check = Instant::now();
            if let Place::Dir(d) = &self.place {
                self.mtime_running = true;
                let (d, g, tx, ctx) = (d.clone(), self.gen, self.tx.clone(), ctx.clone());
                thread::spawn(move || {
                    let m = fs::metadata(&d).and_then(|m| m.modified()).ok();
                    let _ = tx.send(Msg::DirMtime(g, m));
                    ctx.request_repaint();
                });
            }
        }
        // Laufwerke alle 5 s, Netzwerk-Suche alle 60 s
        if !self.dev_running && self.dev_scan.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            self.dev_scan = Some(Instant::now());
            self.dev_running = true;
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            thread::spawn(move || {
                let _ = tx.send(Msg::Devices(devices::drives(), devices::network_mounts()));
                ctx.request_repaint();
            });
        }
        if self.disc_scan.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            self.disc_scan = Some(Instant::now());
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            thread::spawn(move || {
                let _ = tx.send(Msg::Servers(devices::discover()));
                ctx.request_repaint();
            });
        }
        ctx.request_repaint_after(Duration::from_secs(2));
    }

    // ---------- Aktionen ----------

    fn click(&mut self, i: usize, m: Modifiers) {
        let list = self.shown();
        let Some(&ei) = self.visible.get(i) else { return };
        let Some(p) = list.get(ei).map(|e| e.path.clone()) else { return };
        if m.shift {
            if let Some(a) = self.anchor {
                let ps: Vec<PathBuf> = (a.min(i)..=a.max(i))
                    .filter_map(|j| self.visible.get(j).and_then(|&k| list.get(k)).map(|e| e.path.clone()))
                    .collect();
                if !m.command {
                    self.sel.clear();
                }
                self.sel.extend(ps);
                return;
            }
        }
        if m.command {
            if !self.sel.remove(&p) {
                self.sel.insert(p);
            }
        } else {
            self.sel.clear();
            self.sel.insert(p);
        }
        self.anchor = Some(i);
    }

    fn open(&mut self, p: PathBuf, is_dir: bool) {
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if is_dir {
            self.go(Place::Dir(p));
        } else if fsops::is_archive(&name) && !name.ends_with(".iso") {
            // Archive wie Ordner ansehen (ISO-Abbilder öffnet weiter das System, meist zum Einhängen)
            self.busy += 1;
            self.status = tr!("Archiv öffnen …", "Opening archive …").into();
            let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
            thread::spawn(move || {
                let r = fsops::browse(&p).map(|d| (d, p)).map_err(|e| trf!("Archiv öffnen fehlgeschlagen: {e}", "Opening archive failed: {e}"));
                let _ = tx.send(Msg::Browsed(r));
                ctx.request_repaint();
            });
        } else if let Err(e) = fsops::open_path(&p) {
            self.status = trf!("⚠ Öffnen fehlgeschlagen: {e}", "⚠ Opening failed: {e}");
        }
    }

    fn apply(&mut self, act: Act, ctx: &egui::Context) {
        let is_delete = matches!(act, Act::Delete);
        match act {
            Act::Click(i, m) => self.click(i, m),
            Act::Open(p, d) => self.open(p, d),
            Act::OpenSel => {
                let sel: Vec<(PathBuf, bool)> = self.selected().iter().map(|e| (e.path.clone(), e.is_dir)).collect();
                if let [(p, true)] = sel.as_slice() {
                    self.go(Place::Dir(p.clone()));
                } else {
                    for (p, d) in sel.into_iter().filter(|(_, d)| !d) {
                        self.open(p, d);
                    }
                }
            }
            Act::Reveal => {
                if let [p] = self.sel_paths().as_slice() {
                    if let Some(dir) = p.parent() {
                        let p = p.clone();
                        self.go(Place::Dir(dir.to_path_buf()));
                        self.sel.insert(p);
                    }
                }
            }
            Act::Go(p) => self.go(p),
            Act::Back => {
                if let Some(p) = self.back.pop() {
                    let cur = std::mem::replace(&mut self.place, p);
                    self.fwd.push(cur);
                    self.enter();
                }
            }
            Act::Fwd => {
                if let Some(p) = self.fwd.pop() {
                    let cur = std::mem::replace(&mut self.place, p);
                    self.back.push(cur);
                    self.enter();
                }
            }
            Act::Up => {
                // aus der Wurzel eines Archivs geht es in den Ordner der Archivdatei
                let cur = self.cur_dir().map(|d| self.archives.get(&d).cloned().unwrap_or(d));
                if let Some(parent) = cur.as_ref().and_then(|d| d.parent().map(|p| p.to_path_buf())) {
                    let from = cur;
                    self.go(Place::Dir(parent));
                    self.sel.extend(from);
                }
            }
            Act::Copy | Act::Cut => {
                self.clipboard = self.sel_paths();
                self.cut = matches!(act, Act::Cut);
                if !self.clipboard.is_empty() {
                    // auch als text/uri-list ins System legen, damit Dolphin & Co. einfügen können
                    let paths = self.clipboard.clone();
                    if let Some(c) = self.sysclip() {
                        let _ = c.set().file_list(&paths);
                    }
                    let n = self.clipboard.len();
                    self.status = match self.cut {
                        true => trf!("{n} Element(e) ausgeschnitten", "{n} item(s) cut"),
                        false => trf!("{n} Element(e) kopiert", "{n} item(s) copied"),
                    };
                }
            }
            Act::Paste => {
                // Dateien, die ein anderes Programm kopiert hat, gehen der eigenen Liste vor
                // shortcut: »Ausschneiden« in Dolphin (x-kde-cutselection) liest arboard nicht → wird kopiert
                let sys = self.sysclip().and_then(|c| c.get().file_list().ok()).filter(|l| !l.is_empty());
                let (srcs, cut) = match sys {
                    Some(l) if l != self.clipboard => (l, false),
                    _ => (self.clipboard.clone(), self.cut),
                };
                match self.cur_dir() {
                    Some(dir) if !srcs.is_empty() => {
                        if cut {
                            self.clipboard.clear();
                            if let Some(c) = self.sysclip() {
                                let _ = c.clear(); // die Quellen gibt es nach dem Verschieben nicht mehr
                            }
                        }
                        self.paste_to(srcs, dir, cut);
                    }
                    Some(_) => self.status = tr!("Keine Dateien in der Zwischenablage", "No files on the clipboard").into(),
                    None => self.status = tr!("Einfügen geht nur in einem Ordner", "You can only paste into a folder").into(),
                }
            },
            Act::Trash | Act::Delete => {
                let p = self.sel_paths();
                let is_delete = is_delete || self.in_trash(); // im Papierkorb heißt Entf: endgültig
                if p.is_empty() {
                } else if !is_delete && !self.cfg.confirm_trash {
                    self.sel.clear();
                    self.spawn_op(tr!("Papierkorb", "Trash"), move || fsops::trash(p));
                } else {
                    let kind = if is_delete { DialogKind::Delete(p) } else { DialogKind::Trash(p) };
                    self.dialog = Some(Dialog { kind, text: String::new(), focus: true });
                }
            }
            Act::NewTag => {
                let kind = DialogKind::NewTag(self.sel_paths());
                self.dialog = Some(Dialog { kind, text: String::new(), focus: true });
            }
            Act::RenameTag(t) => {
                self.dialog = Some(Dialog { text: t.clone(), kind: DialogKind::RenameTag(t), focus: true });
            }
            Act::TagColor(t, c) => {
                if let Some(d) = self.tags.defs.iter_mut().find(|d| d.name == t) {
                    d.color = c;
                    self.save_tags();
                }
            }
            Act::DeleteTag(t) => {
                self.dialog = Some(Dialog { kind: DialogKind::DeleteTag(t), text: String::new(), focus: true });
            }
            Act::Rename => match self.selected().as_slice() {
                [e] => {
                    self.dialog =
                        Some(Dialog { kind: DialogKind::Rename(e.path.clone()), text: e.name.clone(), focus: true });
                }
                [] => {}
                _ => {
                    let paths = self.sel_paths();
                    self.bulk = Some(Bulk { paths, find: String::new(), replace: String::new(), pattern: "{name}".into(), start: 1 });
                }
            },
            Act::NewFolder => {
                if let Some(d) = self.cur_dir() {
                    self.dialog =
                        Some(Dialog { kind: DialogKind::NewFolder(d), text: tr!("Neuer Ordner", "New Folder").into(), focus: true });
                }
            }
            Act::Drop(srcs, dir, copy) => {
                let srcs: Vec<PathBuf> = srcs.into_iter().filter(|s| s != &dir).collect();
                if !srcs.is_empty() {
                    self.paste_to(srcs, dir, !copy);
                }
            }
            Act::NewTab(p) => {
                let place = p.map(Place::Dir).unwrap_or_else(|| self.place.clone());
                self.tabs[self.active] = self.snapshot();
                self.tabs.push(TabSaved::new(place));
                self.active = self.tabs.len() - 1;
                self.restore(self.tabs[self.active].clone());
            }
            Act::SwitchTab(i) => self.switch_tab(i),
            Act::NextTab(d) => {
                let n = self.tabs.len() as isize;
                self.switch_tab((self.active as isize + d).rem_euclid(n) as usize);
            }
            Act::CloseTab(i) => {
                if self.tabs.len() <= 1 || i >= self.tabs.len() {
                    return;
                }
                self.tabs.remove(i);
                if i == self.active {
                    self.active = i.min(self.tabs.len() - 1);
                    self.restore(self.tabs[self.active].clone());
                } else if i < self.active {
                    self.active -= 1;
                }
            }
            Act::Pack(ext) => {
                let paths = self.sel_paths();
                let Some(dir) = paths.first().and_then(|p| p.parent()).map(|p| p.to_path_buf()) else { return };
                let base = match paths.as_slice() {
                    [p] => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(tr!("Archiv", "Archive").into()),
                    _ => tr!("Archiv", "Archive").into(),
                };
                let dest = fsops::unique_dest(&dir, format!("{base}.{ext}").as_ref());
                self.spawn_op(tr!("Packen", "Packing"), move || fsops::pack(paths, dest, ext));
            }
            Act::Unpack => {
                if let [p] = self.sel_paths().as_slice() {
                    let p = p.clone();
                    self.spawn_op(tr!("Entpacken", "Extracting"), move || fsops::unpack(p));
                }
            }
            Act::Tag(t) => {
                let paths = self.sel_paths();
                let all = paths.iter().all(|p| self.tags.get(p).contains(&t));
                for p in &paths {
                    if all {
                        self.tags.remove(p, &t);
                    } else {
                        self.tags.add(p, t.clone());
                    }
                }
                self.save_tags();
                if matches!(self.place, Place::Tag(_)) {
                    self.load();
                }
                self.dirty = true;
            }
            Act::Terminal(p, root) => {
                let dir = if p.is_dir() { p.clone() } else { p.parent().map(Path::to_path_buf).unwrap_or_default() };
                let run: Vec<&std::ffi::OsStr> = match (root, p.is_dir()) {
                    (false, _) => vec![],
                    (true, true) => vec!["sudo".as_ref(), "-s".as_ref()],
                    (true, false) => vec!["sudoedit".as_ref(), "--".as_ref(), p.as_os_str()], // "--": Dateiname nie als Option
                };
                if let Err(e) = fsops::terminal(&dir, &run, &self.cfg.terminal) {
                    self.status = e;
                }
            }
            Act::CopyPath => {
                let s: Vec<String> = self.sel_paths().iter().map(|p| p.to_string_lossy().into_owned()).collect();
                ctx.copy_text(s.join("\n"));
            }
            Act::Sort(k) => {
                let asc = if self.look.sort == k { !self.look.asc } else { true };
                self.set_look(DirView { sort: k, asc, ..self.look });
            }
            Act::SelectAll => {
                let all: Vec<PathBuf> = self.visible.iter().filter_map(|&i| self.shown().get(i)).map(|e| e.path.clone()).collect();
                self.sel.extend(all);
            }
            Act::Deselect => {
                self.sel.clear();
                self.anchor = None;
            }
            Act::Move(d) => {
                if self.visible.is_empty() {
                    return;
                }
                let cur = self.anchor.map_or(-1, |a| a as isize);
                let i = (cur + d).clamp(0, self.visible.len() as isize - 1) as usize;
                self.click(i, Modifiers::NONE);
                self.scroll_to = Some(i);
            }
            Act::FocusSearch => ctx.memory_mut(|m| m.request_focus(egui::Id::unique("search"))),
            Act::ToggleHidden => {
                self.cfg.show_hidden = !self.cfg.show_hidden;
                self.save_cfg();
                self.refresh();
            }
            Act::Refresh => {
                self.places = places();
                self.dev_scan = None;
                self.refresh();
            }
            Act::Mount(dev) => {
                self.busy += 1;
                self.status = tr!("Einhängen …", "Mounting …").into();
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                thread::spawn(move || {
                    let _ = tx.send(Msg::Mounted(devices::mount(&dev), None));
                    ctx.request_repaint();
                });
            }
            Act::Unmount(dev) => {
                // nicht im auszuhängenden Laufwerk stehen bleiben
                let mount = self.drives.iter().find(|d| d.dev.as_ref() == Some(&dev)).and_then(|d| d.mount.clone());
                if let (Some(m), Some(cur)) = (mount, self.cur_dir()) {
                    if cur.starts_with(&m) {
                        self.go(Place::Dir(dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))));
                    }
                }
                self.busy += 1;
                self.status = tr!("Aushängen …", "Unmounting …").into();
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                thread::spawn(move || {
                    let _ = tx.send(Msg::Unmounted(devices::unmount(&dev)));
                    ctx.request_repaint();
                });
            }
            Act::Connect(url) => {
                self.busy += 1;
                self.status = trf!("Verbinde mit {url} …", "Connecting to {url} …");
                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                thread::spawn(move || {
                    let r = devices::mount_url(&url);
                    let _ = tx.send(Msg::Mounted(r, Some(url)));
                    ctx.request_repaint();
                });
            }
            Act::ConnectDialog(url) => {
                self.dialog = Some(Dialog { kind: DialogKind::Connect, text: url, focus: true });
            }
            Act::Settings => self.show_settings = !self.show_settings,
            Act::Undo => match self.undo.pop() {
                Some(u) => self.spawn_op(tr!("Rückgängig", "Undo"), move || fsops::undo(u)),
                None => self.status = tr!("Nichts rückgängig zu machen", "Nothing to undo").into(),
            },
            Act::Bookmark(p) => {
                let s = p.to_string_lossy().into_owned();
                if !self.cfg.bookmarks.contains(&s) {
                    self.cfg.bookmarks.push(s);
                    self.save_cfg();
                }
            }
            Act::Unbookmark(i) => {
                if i < self.cfg.bookmarks.len() {
                    self.cfg.bookmarks.remove(i);
                    self.save_cfg();
                }
            }
            Act::Type(t) => {
                if self.typed.1.elapsed() > Duration::from_millis(1000) {
                    self.typed.0.clear();
                }
                self.typed = (self.typed.0.clone() + &t.to_lowercase(), Instant::now());
                let list = self.shown();
                if let Some(i) = self.visible.iter().position(|&j| list[j].lname.starts_with(&self.typed.0)) {
                    self.click(i, Modifiers::NONE);
                    self.scroll_to = Some(i);
                }
            }
            Act::ToggleFilter => {
                self.filter = if self.filter.is_some() { None } else { Some(String::new()) };
                if self.filter.is_some() {
                    ctx.memory_mut(|m| m.request_focus(egui::Id::unique("filter")));
                }
                self.dirty = true;
            }
            Act::OpenWith(exec) => {
                let files: Vec<PathBuf> = self.selected().iter().filter(|e| !e.is_dir).map(|e| e.path.clone()).collect();
                if let Err(e) = apps::launch(&exec, &files) {
                    self.status = trf!("⚠ Öffnen mit: {e}", "⚠ Open with: {e}");
                }
            }
            Act::Mail => {
                let mut c = std::process::Command::new("xdg-email");
                for p in self.sel_paths() {
                    c.arg("--attach").arg(p);
                }
                if let Err(e) = fsops::spawn_detached(&mut c) {
                    self.status = format!("⚠ E-Mail: {e}");
                }
            }
            Act::KdeConnect(id) => {
                for p in self.sel_paths() {
                    let mut c = std::process::Command::new("kdeconnect-cli");
                    c.args(["-d", &id, "--share"]).arg(p);
                    if let Err(e) = fsops::spawn_detached(&mut c) {
                        self.status = format!("⚠ KDE Connect: {e}");
                    }
                }
            }
            Act::RunAction(i) => {
                let (Some(a), Some(dir)) = (self.cfg.actions.get(i), self.cur_dir().or_else(dirs::home_dir)) else { return };
                if let Err(e) = fsops::run_action(&a.command, &dir, &self.sel_paths()) {
                    self.status = format!("⚠ {}: {e}", a.name);
                }
            }
            Act::Properties => {
                let target = self.selected().first().map(|e| e.path.clone()).or_else(|| self.cur_dir());
                let Some(p) = target else { return };
                let Ok(m) = fs::symlink_metadata(&p) else { return };
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                let is_dir = fs::metadata(&p).is_ok_and(|m| m.is_dir());
                let owner = format!("{}:{}", fsops::user_name(m.uid()), fsops::group_name(m.gid()));
                let link = fs::read_link(&p).ok();
                if is_dir {
                    let (tx, ctx, d) = (self.tx.clone(), self.ctx.clone(), p.clone());
                    thread::spawn(move || {
                        let (t, f, parts) = fsops::usage(&d);
                        let _ = tx.send(Msg::Usage(d, t, f, parts));
                        ctx.request_repaint();
                    });
                }
                // bei Verknüpfungen die Rechte des Ziels (die der Verknüpfung selbst sind immer rwx)
                let mode = fs::metadata(&p).unwrap_or(m).permissions().mode();
                self.props = Some(Props { path: p, is_dir, mode, owner, link, usage: None, hash: None, hashing: false, compare: String::new() });
            }
            Act::ToggleSplit => {
                if self.split.take().is_none() {
                    let mut entries = self.entries.clone();
                    sort_simple(&mut entries);
                    self.split = Some(Split { tab: TabSaved::new(self.place.clone()), entries, gen: 0, left: false });
                }
            }
            Act::FocusSplit => {
                let Some(mut s) = self.split.take() else { return };
                let other = std::mem::replace(&mut s.tab, self.snapshot());
                let mut mine = std::mem::take(&mut self.entries);
                sort_simple(&mut mine);
                let theirs = std::mem::replace(&mut s.entries, mine);
                s.left = !s.left; // die Hälften bleiben, wo sie sind; nur die aktive wechselt
                self.split = Some(s);
                self.git.clear();
                self.restore(other);
                self.entries = theirs; // sofort zeigen, restore() lädt frisch nach
            }
            Act::SplitGo(d) => {
                if let Some(s) = self.split.as_mut() {
                    let old = std::mem::replace(&mut s.tab.place, Place::Dir(d));
                    s.tab.back.push(old);
                    s.entries.clear();
                }
                self.load_split();
            }
            Act::SplitUp => {
                if let Some(up) = self.split_dir().and_then(|d| d.parent().map(Path::to_path_buf)) {
                    self.apply(Act::SplitGo(up), ctx);
                }
            }
            Act::Compare => {
                let (Some(mut a), Some(mut b), Some(s)) = (self.cur_dir(), self.split_dir(), self.split.as_ref()) else {
                    self.status = tr!("Vergleichen geht mit der geteilten Ansicht (F3) und zwei Ordnern", "Comparing needs split view (F3) and two folders").into();
                    return;
                };
                if s.left {
                    std::mem::swap(&mut a, &mut b);
                }
                if a.starts_with(&b) || b.starts_with(&a) {
                    self.status = tr!("⚠ Ein Ordner liegt im anderen – das lässt sich nicht sinnvoll vergleichen", "⚠ One folder is inside the other – they can't be compared sensibly").into();
                    return;
                }
                self.cmp = Some(Cmp { a: a.clone(), b: b.clone(), diffs: None, off: HashSet::new() });
                let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
                thread::spawn(move || {
                    let _ = tx.send(Msg::Compared(fsops::compare(&a, &b)));
                    ctx.request_repaint();
                });
            }
            Act::Repack => {
                let Some(d) = self.cur_dir() else { return };
                let Some((c, a)) = self.archives.iter().find(|(c, _)| d.starts_with(c)).map(|(c, a)| (c.clone(), a.clone())) else { return };
                self.spawn_op(tr!("Archiv schreiben", "Writing archive"), move || fsops::repack(&c, &a));
            }
            Act::Select(p) => {
                self.sel.clear();
                self.sel.insert(p);
            }
            Act::Usage(dir) => {
                let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.usage = Some(Usage { dir: dir.clone(), items: None, cancel: cancel.clone() });
                let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
                thread::spawn(move || {
                    let items = fsops::disk_usage(&dir, &cancel);
                    if !cancel.load(Relaxed) {
                        let _ = tx.send(Msg::DiskUsage(dir, items));
                        ctx.request_repaint();
                    }
                });
            }
            Act::Shelve(paths) => {
                for p in paths {
                    if !self.shelf.contains(&p) {
                        self.shelf.push(p);
                    }
                }
            }
            Act::Unshelve(p) => match p {
                Some(p) => self.shelf.retain(|x| *x != p),
                None => self.shelf.clear(),
            },
            Act::FindDups => {
                let Some(d) = self.cur_dir() else { return };
                self.dups = Some(Dups { groups: None, marked: HashSet::new() });
                let (tx, ctx, hidden) = (self.tx.clone(), self.ctx.clone(), self.cfg.show_hidden);
                thread::spawn(move || {
                    let _ = tx.send(Msg::Dups(fsops::duplicates(&d, hidden)));
                    ctx.request_repaint();
                });
            }
            Act::EmptyTrash => {
                // auch versteckte Einträge, unabhängig von der Ansicht
                let all = fsops::trash_dir().and_then(|t| fsops::list_dir(&t, true).ok()).unwrap_or_default();
                let p: Vec<PathBuf> = all.into_iter().map(|e| e.path).collect();
                if !p.is_empty() {
                    self.dialog = Some(Dialog { kind: DialogKind::Delete(p), text: String::new(), focus: true });
                }
            }
            Act::Restore => {
                let p = self.sel_paths();
                self.sel.clear();
                self.spawn_op(tr!("Wiederherstellen", "Restore"), move || fsops::restore(p));
            }
            Act::TogglePreview => {
                self.cfg.preview = !self.cfg.preview;
                self.save_cfg();
            }
            Act::QuickLook => self.quick = !self.quick && !self.selected().is_empty(),
        }
    }

    fn keys(&self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        // Maus-Seitentasten (4/5) gelten auch, wenn das Suchfeld den Fokus hat
        let (back, fwd) = ctx.input(|i| (i.pointer.button_pressed(PointerButton::Extra1), i.pointer.button_pressed(PointerButton::Extra2)));
        if back && self.dialog.is_none() {
            acts.push(Act::Back);
        }
        if fwd && self.dialog.is_none() {
            acts.push(Act::Fwd);
        }
        if ctx.egui_wants_keyboard_input() || self.dialog.is_some() {
            return;
        }
        let grid = self.look.view == View::Kacheln;
        let miller = self.look.view == View::Spalten;
        let into = matches!(self.selected()[..], [e] if e.is_dir);
        let step = if grid { self.cols.get().max(1) as isize } else { 1 };
        ctx.input(|i| {
            let cmd = i.modifiers.command;
            let ev = |f: fn(&Event) -> bool| i.events.iter().any(f);
            if ev(|e| matches!(e, Event::Copy)) || (cmd && i.key_pressed(Key::C)) {
                acts.push(Act::Copy);
            }
            if ev(|e| matches!(e, Event::Cut)) || (cmd && i.key_pressed(Key::X)) {
                acts.push(Act::Cut);
            }
            if ev(|e| matches!(e, Event::Paste(_))) || (cmd && i.key_pressed(Key::V)) {
                acts.push(Act::Paste);
            }
            let k = |key| i.key_pressed(key);
            let alt = i.modifiers.alt;
            // Buchstaben tippen = zur Datei springen (Leertaste bleibt Schnellansicht)
            let typed: String = i
                .events
                .iter()
                .filter_map(|e| match e {
                    Event::Text(t) if !cmd && !alt => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            if !typed.trim().is_empty() {
                acts.push(Act::Type(typed));
            }
            for (hit, a) in [
                (cmd && k(Key::A), Act::SelectAll),
                (cmd && k(Key::Z), Act::Undo),
                (cmd && k(Key::I), Act::ToggleFilter),
                (alt && k(Key::Enter), Act::Properties),
                (k(Key::Space) || (self.quick && k(Key::Escape)), Act::QuickLook),
                (k(Key::F11), Act::TogglePreview),
                (k(Key::F3), Act::ToggleSplit),
                (cmd && k(Key::T), Act::NewTab(None)),
                (cmd && k(Key::W), Act::CloseTab(self.active)),
                (cmd && !i.modifiers.shift && k(Key::Tab), Act::NextTab(1)),
                (cmd && i.modifiers.shift && k(Key::Tab), Act::NextTab(-1)),
                (cmd && k(Key::F), Act::FocusSearch),
                (cmd && k(Key::H), Act::ToggleHidden),
                (cmd && k(Key::Comma), Act::Settings),
                (cmd && i.modifiers.shift && k(Key::N), Act::NewFolder),
                (k(Key::Delete) && !i.modifiers.shift, Act::Trash),
                (k(Key::Delete) && i.modifiers.shift, Act::Delete),
                (k(Key::F2), Act::Rename),
                (k(Key::F5), Act::Refresh),
                (k(Key::Enter) && !alt, Act::OpenSel),
                (k(Key::Backspace) || (alt && k(Key::ArrowUp)), Act::Up),
                (alt && k(Key::ArrowLeft), Act::Back),
                (alt && k(Key::ArrowRight), Act::Fwd),
                (!alt && k(Key::ArrowDown), Act::Move(step)),
                (!alt && k(Key::ArrowUp), Act::Move(-step)),
                (!alt && grid && k(Key::ArrowRight), Act::Move(1)),
                (!alt && grid && k(Key::ArrowLeft), Act::Move(-1)),
                (!alt && miller && k(Key::ArrowLeft), Act::Up),
                (!alt && miller && into && k(Key::ArrowRight), Act::OpenSel),
                (k(Key::Escape) && !self.quick, Act::Deselect),
            ] {
                if hit {
                    acts.push(a);
                }
            }
        });
    }

    // ---------- UI ----------

    /// Kopfleiste wie bei Dolphin: eine Zeile; Tabs nur ab zwei
    fn top(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        // freie Fläche der Leiste = Titelleiste: ziehen verschiebt, Doppelklick maximiert (Knöpfe liegen darüber)
        let drag = ui.interact(ui.max_rect(), ui.scope_id().with("titlebar"), Sense::click_and_drag());
        if drag.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        if self.tabs.len() > 1 {
            self.tab_bar(ui, acts);
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add(egui::Image::new(&logo(ui.ctx())).fit_to_exact_size(vec2(20.0, 20.0)));
            ui.add_space(8.0);
            if tool_button(ui, icons::ARROW_LEFT, false, !self.back.is_empty(), tr!("Zurück (Alt+←)", "Back (Alt+←)")).clicked() {
                acts.push(Act::Back);
            }
            if tool_button(ui, icons::ARROW_RIGHT, false, !self.fwd.is_empty(), tr!("Vor (Alt+→)", "Forward (Alt+→)")).clicked() {
                acts.push(Act::Fwd);
            }
            let up = self.cur_dir().is_some_and(|d| d.parent().is_some());
            if tool_button(ui, icons::ARROW_UP, false, up, tr!("Übergeordneter Ordner (Backspace)", "Parent folder (Backspace)")).clicked() {
                acts.push(Act::Up);
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                window_buttons(ui);
                ui.add(egui::Separator::default().vertical().spacing(8.0));
                self.main_menu(ui, acts);
                let mut changed = false;
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .id(egui::Id::unique("search"))
                        .hint_text(ic(icons::MAGNIFYING_GLASS, tr!("Suchen (Strg+F)", "Search (Ctrl+F)")))
                        .desired_width(170.0),
                );
                if self.searching() && tool_button(ui, icons::X, false, true, tr!("Suche beenden", "End search")).clicked() {
                    self.query.clear();
                    changed = true;
                }
                if r.changed() || changed {
                    self.sel.clear();
                    self.anchor = None;
                    self.query_changed = Some(Instant::now());
                    if !self.searching() {
                        self.start_search();
                    }
                }
                ui.add_space(4.0);
                if tool_button(ui, icons::SQUARE_SPLIT_HORIZONTAL, self.split.is_some(), true, tr!("Geteilte Ansicht (F3)", "Split view (F3)")).clicked() {
                    acts.push(Act::ToggleSplit);
                }
                self.view_menu(ui, acts);
                self.filter_menu(ui, acts);
                // Ansichtsmodus als zusammenhängender Umschalter
                egui::Frame::new().fill(pal().widget).corner_radius(R).inner_margin(2).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (v, icon, tip) in
                        [(View::Spalten, icons::COLUMNS, tr!("Spalten", "Columns")), (View::Details, icons::TABLE, tr!("Details", "Details")), (View::Liste, icons::LIST_BULLETS, tr!("Liste", "List")), (View::Kacheln, icons::SQUARES_FOUR, tr!("Kacheln", "Icons"))]
                    {
                        if tool_button(ui, icon, self.look.view == v, true, tip).clicked() {
                            self.set_look(DirView { view: v, ..self.look });
                        }
                    }
                });
                ui.add_space(8.0);
                // Pfadleiste leicht abgesetzt, damit sie als Feld erkennbar ist
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    egui::Frame::new().fill(pal().bg).corner_radius(R).inner_margin(egui::Margin::symmetric(4, 0)).show(ui, |ui| {
                        ui.set_min_size(vec2(ui.available_width(), BTN.y));
                        self.breadcrumbs(ui, acts)
                    });
                });
            });
        });
    }

    /// Menü "Filter": Art der Dateien, Tags, Namensfilter. Hervorgehoben, solange etwas filtert.
    fn filter_menu(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let active = self.cat != Cat::Alle || self.tag_filter.is_some() || self.filter.is_some();
        let label = match self.cat {
            c if c != Cat::Alle => cat_name(c).to_string(),
            _ => self.tag_filter.clone().unwrap_or_else(|| tr!("Filter", "Filter").into()),
        };
        let b = egui::Button::new(format!("{}  {label}  {}", icons::FUNNEL, icons::CARET_DOWN)).min_size(BTN).frame_when_inactive(active).selected(active);
        egui::containers::menu::MenuButton::from_button(b).ui(ui, |ui| {
            ui.set_min_width(220.0);
            ui.label(RichText::new(tr!("Art", "Kind")).small().color(pal().dim));
            for (c, icon) in CATS {
                if choice_item(ui, self.cat == c, icon, cat_name(c)) {
                    self.cat = c;
                    self.dirty = true;
                }
            }
            if !self.tags.defs.is_empty() {
                ui.separator();
                ui.label(RichText::new(tr!("Tag", "Tag")).small().color(pal().dim));
                for d in &self.tags.defs {
                    let on = self.tag_filter.as_ref() == Some(&d.name);
                    let b = egui::Button::new(RichText::new(ic(icons::CIRCLE, &d.name)).color(self.tags.color(&d.name))).selected(on);
                    if ui.add(b).clicked() {
                        self.tag_filter = if on { None } else { Some(d.name.clone()) };
                        self.dirty = true;
                        ui.close();
                    }
                }
            }
            ui.separator();
            menu_item(ui, acts, icons::MAGNIFYING_GLASS, tr!("Nach Namen filtern …", "Filter by name …"), tr!("Strg+I", "Ctrl+I"), Act::ToggleFilter);
            if active && ui.button(ic(icons::X, tr!("Alle Filter aufheben", "Clear all filters"))).clicked() {
                (self.cat, self.tag_filter) = (Cat::Alle, None);
                if self.filter.is_some() {
                    acts.push(Act::ToggleFilter);
                }
                self.dirty = true;
                ui.close();
            }
        });
    }

    /// Menü "Ansicht": Sortierung und was angezeigt wird (bei Dolphin im Menü "Ansicht")
    fn view_menu(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let b = egui::Button::new(trf!("{}  Ansicht  {}", "{}  View  {}", icons::SLIDERS_HORIZONTAL, icons::CARET_DOWN)).min_size(BTN).frame_when_inactive(false);
        egui::containers::menu::MenuButton::from_button(b).ui(ui, |ui| {
            ui.set_min_width(240.0);
            ui.label(RichText::new(tr!("Sortieren nach", "Sort by")).small().color(pal().dim));
            for (k, name) in [(SortKey::Name, tr!("Name", "Name")), (SortKey::Groesse, tr!("Größe", "Size")), (SortKey::Geaendert, tr!("Änderungsdatum", "Date modified")), (SortKey::Typ, tr!("Typ", "Type"))] {
                if choice_item(ui, self.look.sort == k, "", name) && self.look.sort != k {
                    acts.push(Act::Sort(k));
                }
            }
            ui.separator();
            for (asc, name) in [(true, tr!("Aufsteigend", "Ascending")), (false, tr!("Absteigend", "Descending"))] {
                if choice_item(ui, self.look.asc == asc, "", name) && self.look.asc != asc {
                    self.set_look(DirView { asc, ..self.look });
                }
            }
            ui.separator();
            check_item(ui, acts, self.cfg.show_hidden, tr!("Versteckte Dateien", "Hidden files"), tr!("Strg+H", "Ctrl+H"), Act::ToggleHidden);
            check_item(ui, acts, self.cfg.preview, tr!("Vorschau-Leiste", "Preview panel"), "F11", Act::TogglePreview);
            check_item(ui, acts, self.split.is_some(), tr!("Geteilte Ansicht", "Split view"), "F3", Act::ToggleSplit);
            ui.separator();
            menu_item(ui, acts, icons::ARROWS_CLOCKWISE, tr!("Aktualisieren", "Refresh"), "F5", Act::Refresh);
        });
    }

    /// Hauptmenü (☰) wie bei Dolphin: was nicht in die Leiste gehört
    fn main_menu(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let b = egui::Button::new(RichText::new(icons::LIST).size(ICON)).min_size(BTN).frame_when_inactive(false);
        let mut rules = false;
        egui::containers::menu::MenuButton::from_button(b).ui(ui, |ui| {
            ui.set_min_width(240.0);
            menu_item(ui, acts, icons::TABS, tr!("Neuer Tab", "New Tab"), tr!("Strg+T", "Ctrl+T"), Act::NewTab(None));
            menu_item(ui, acts, icons::FOLDER_PLUS, tr!("Neuer Ordner", "New Folder"), tr!("Strg+Umschalt+N", "Ctrl+Shift+N"), Act::NewFolder);
            if let Some(d) = self.cur_dir() {
                menu_item(ui, acts, icons::CHART_PIE, tr!("Speicherbelegung", "Disk usage"), "", Act::Usage(d));
            }
            ui.separator();
            if ui.button(ic(icons::LIGHTNING, tr!("Automatisierungen …", "Automations …"))).clicked() {
                rules = true;
                ui.close();
            }
            menu_item(ui, acts, icons::GEAR, tr!("Einstellungen …", "Settings …"), tr!("Strg+,", "Ctrl+,"), Act::Settings);
        });
        if rules {
            self.show_rules = true;
        }
    }

    /// Pfadleiste: ab dem persönlichen Ordner; was nicht passt, steckt vorne hinter "…"
    fn breadcrumbs(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        if let Some(text) = &mut self.path_edit {
            let r = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width()));
            if r.lost_focus() {
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    let p = store::expand(text);
                    if p.is_dir() {
                        acts.push(Act::Go(Place::Dir(p)));
                    } else {
                        self.status = trf!("⚠ Ordner nicht gefunden: {}", "⚠ Folder not found: {}", p.display());
                    }
                }
                self.path_edit = None;
            } else {
                r.request_focus();
            }
            return;
        }
        let d = match &self.place {
            Place::Tag(t) => {
                ui.label(RichText::new(ic(icons::TAG, t)).color(self.tags.color(t)).strong());
                return;
            }
            Place::Recent => {
                ui.label(RichText::new(ic(icons::CLOCK_COUNTER_CLOCKWISE, tr!("Zuletzt benutzt", "Recent"))).strong());
                return;
            }
            Place::Dir(d) => d.clone(),
        };
        let crumbs = |p: &Path| -> Vec<(String, PathBuf)> {
            let home = dirs::home_dir().filter(|h| p.starts_with(h));
            let mut v: Vec<(String, PathBuf)> = p
                .ancestors()
                .take_while(|a| home.as_ref().is_none_or(|h| a.starts_with(h)))
                .map(|a| (a.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned()), a.to_path_buf()))
                .collect();
            v.reverse();
            if let (Some(h), Some(first)) = (&home, v.first_mut()) {
                *first = (ic(icons::HOUSE, tr!("Persönlich", "Home")), h.clone());
            }
            v
        };
        let archive = self.archives.iter().find(|(c, _)| d.starts_with(c)).map(|(c, a)| (c.clone(), a.clone()));
        // im Archiv: Weg zur Archivdatei statt zum Cache-Ordner zeigen
        let parts = match &archive {
            Some((c, a)) => {
                let mut v = a.parent().map(crumbs).unwrap_or_default();
                v.push((ic(icons::PACKAGE, &place_title(&Place::Dir(c.clone()))), c.clone()));
                let mut cur = c.clone();
                for part in d.strip_prefix(c).unwrap_or(Path::new("")).iter() {
                    cur.push(part);
                    v.push((part.to_string_lossy().into_owned(), cur.clone()));
                }
                v
            }
            None => crumbs(&d),
        };
        // rechts Platz für Bearbeiten (und Speichern im Archiv) lassen
        let reserve = BTN.x * if archive.is_some() { 2.0 } else { 1.0 } + 12.0;
        let font = FontId::proportional(T_BODY);
        let width = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), pal().text).size().x + 12.0 + 12.0;
        let mut room = ui.available_width() - reserve - width("…");
        let mut first = parts.len().saturating_sub(1);
        room -= width(&parts[first].0);
        while first > 0 && room >= width(&parts[first - 1].0) {
            first -= 1;
            room -= width(&parts[first].0);
        }
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().button_padding.x = 6.0;
        let sep = |ui: &mut Ui| ui.label(RichText::new(icons::CARET_RIGHT).size(T_SMALL).color(pal().dim));
        if first > 0 {
            let b = egui::Button::new(RichText::new("…").color(pal().dim)).frame_when_inactive(false);
            egui::containers::menu::MenuButton::from_button(b).ui(ui, |ui| {
                for (name, p) in parts[..first].iter().rev() {
                    menu_item(ui, acts, "", name, "", Act::Go(Place::Dir(p.clone())));
                }
            });
            sep(ui);
        }
        for (i, (name, p)) in parts.iter().enumerate().skip(first) {
            let last = i + 1 == parts.len();
            let txt = RichText::new(name).color(if last { pal().text } else { pal().dim });
            let r = ui.add(egui::Button::new(if last { txt.strong() } else { txt }).frame_when_inactive(false));
            if r.clicked() {
                acts.push(Act::Go(Place::Dir(p.clone())));
            }
            self.drop_target(ui, &r, r.rect, p, acts);
            if !last {
                sep(ui);
            }
        }
        // freie Fläche anklicken = Pfad eintippen (wie bei Dolphin)
        let (_, resp) = ui.allocate_exact_size(vec2((ui.available_width() - reserve).max(0.0), BTN.y), Sense::click());
        if resp.on_hover_cursor(egui::CursorIcon::Text).clicked() {
            self.path_edit = Some(d.to_string_lossy().into_owned());
        }
        ui.spacing_mut().item_spacing.x = 2.0;
        if tool_button(ui, icons::PENCIL_SIMPLE, false, true, tr!("Pfad eingeben", "Enter path")).clicked() {
            self.path_edit = Some(d.to_string_lossy().into_owned());
        }
        if archive.is_some() && tool_button(ui, icons::FLOPPY_DISK, false, true, tr!("Änderungen ins Archiv schreiben", "Write changes to archive")).clicked() {
            acts.push(Act::Repack);
        }
    }

    fn tab_bar(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let n = self.tabs.len();
            let w = ((ui.available_width() - 40.0) / n as f32 - 4.0).clamp(60.0, 200.0);
            for i in 0..n {
                let place = if i == self.active { &self.place } else { &self.tabs[i].place };
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
                let on = i == self.active;
                let bg = if on {
                    pal().hover
                } else if resp.hovered() {
                    pal().widget
                } else {
                    Color32::TRANSPARENT
                };
                let p = ui.painter_at(rect);
                p.rect_filled(rect, R, bg);
                if on {
                    p.hline(rect.shrink2(vec2(10.0, 0.0)).x_range(), rect.bottom() - 1.0, Stroke::new(2.0, pal().accent));
                }
                let f = FontId::proportional(T_BODY);
                let title = elide(&p, &place_title(place), &f, w - (if n > 1 { 40.0 } else { 20.0 }));
                p.text(pos2(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, title, f, if on { pal().text } else { pal().dim });
                if n > 1 {
                    let cr = Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(18.0, 18.0));
                    let close = ui.interact(cr, ui.scope_id().with(("tabclose", i)), Sense::click());
                    if close.hovered() {
                        p.rect_filled(cr, R_SMALL, tint(20));
                    }
                    p.text(cr.center(), Align2::CENTER_CENTER, icons::X, FontId::proportional(T_SMALL), pal().dim);
                    if close.clicked() {
                        acts.push(Act::CloseTab(i));
                    }
                }
                if resp.clicked() {
                    acts.push(Act::SwitchTab(i));
                }
                if resp.middle_clicked() {
                    acts.push(Act::CloseTab(i));
                }
                if let Place::Dir(d) = place {
                    self.drop_target(ui, &resp, rect, d, acts);
                }
            }
            if tool_button(ui, icons::PLUS, false, true, tr!("Neuer Tab (Strg+T)", "New tab (Ctrl+T)")).clicked() {
                acts.push(Act::NewTab(None));
            }
        });
    }

    /// Ablageziel für Drag & Drop; Strg gedrückt = kopieren, sonst verschieben.
    fn drop_target(&self, ui: &Ui, resp: &Response, rect: Rect, dir: &Path, acts: &mut Vec<Act>) {
        let ok = |p: &DragPaths| !p.0.iter().any(|x| x == dir || dir.starts_with(x));
        if resp.dnd_hover_payload::<DragPaths>().is_some_and(|p| ok(&p)) {
            ui.painter().rect_stroke(rect.shrink(1.0), R, Stroke::new(2.0, pal().accent), egui::StrokeKind::Inside);
        }
        if let Some(p) = resp.dnd_release_payload::<DragPaths>() {
            if ok(&p) {
                let copy = ui.input(|i| i.modifiers.command);
                acts.push(Act::Drop(p.0.clone(), dir.to_path_buf(), copy));
            }
        }
    }

    /// Ablage: Dateien hineinziehen, weiterstöbern, woanders (auch in andere Programme) wieder herausziehen
    fn shelf_ui(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        self.shelf.retain(|p| p.symlink_metadata().is_ok()); // verschoben oder gelöscht
        section(ui, tr!("Ablage", "Shelf"));
        let top = ui.cursor().min;
        if self.shelf.is_empty() {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
            ui.painter().rect_stroke(rect.shrink(2.0), R, Stroke::new(1.0, pal().line), egui::StrokeKind::Inside);
            let t = tr!("Dateien hierher ziehen", "Drag files here");
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, t, FontId::proportional(T_SMALL), pal().dim);
        }
        for p in &self.shelf {
            let e = Entry::from_path(p.clone());
            let (ico, col) = icon(&e);
            let r = side_item(ui, false, ico, col, &e.name, None).interact(Sense::click_and_drag()).on_hover_text(p.display().to_string());
            if r.dragged() {
                r.dnd_set_drag_payload(DragPaths(vec![p.clone()]));
            }
            if r.clicked() {
                if let Some(dir) = p.parent() {
                    acts.push(Act::Go(Place::Dir(dir.to_path_buf())));
                    acts.push(Act::Select(p.clone()));
                }
            }
            r.context_menu(|ui| menu_item(ui, acts, icons::X, tr!("Aus der Ablage nehmen", "Remove from shelf"), "", Act::Unshelve(Some(p.clone()))));
        }
        if self.shelf.len() > 1 {
            ui.horizontal(|ui| {
                let all = ui.add(egui::Button::new(RichText::new(ic(icons::HAND_GRABBING, &trf!("Alle {} ziehen", "Drag all {}", self.shelf.len()))).size(T_SMALL)).frame_when_inactive(false).sense(Sense::click_and_drag()));
                if all.dragged() {
                    all.dnd_set_drag_payload(DragPaths(self.shelf.clone()));
                }
                if ui.add(egui::Button::new(RichText::new(tr!("Leeren", "Clear")).size(T_SMALL)).frame_when_inactive(false)).clicked() {
                    acts.push(Act::Unshelve(None));
                }
            });
        }
        // die ganze Ablage ist Ziel (von Hand geprüft, damit die Zeilen klick- und ziehbar bleiben)
        let rect = Rect::from_min_max(top, pos2(ui.max_rect().right(), ui.cursor().min.y));
        if let Some(p) = egui::DragAndDrop::payload::<DragPaths>(ui.ctx()).filter(|_| ui.rect_contains_pointer(rect)) {
            if p.0.iter().any(|x| !self.shelf.contains(x)) {
                ui.painter().rect_stroke(rect, R, Stroke::new(2.0, pal().accent), egui::StrokeKind::Inside);
                if ui.input(|i| i.pointer.any_released()) {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                    acts.push(Act::Shelve(p.0.clone()));
                }
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            section(ui, tr!("Orte", "Places"));
            for (icon, name, p) in &self.places {
                let on = self.place == Place::Dir(p.clone());
                let r = side_item(ui, on, icon, pal().accent, name, None);
                if r.clicked() {
                    acts.push(Act::Go(Place::Dir(p.clone())));
                }
                if r.middle_clicked() {
                    acts.push(Act::NewTab(Some(p.clone())));
                }
                self.drop_target(ui, &r, r.rect, p, acts);
            }
            let r = side_item(ui, self.place == Place::Recent, icons::CLOCK_COUNTER_CLOCKWISE, pal().accent, tr!("Zuletzt benutzt", "Recent"), None);
            if r.clicked() {
                acts.push(Act::Go(Place::Recent));
            }
            self.shelf_ui(ui, acts);
            if !self.cfg.bookmarks.is_empty() {
                section(ui, tr!("Lesezeichen", "Bookmarks"));
            }
            for (i, b) in self.cfg.bookmarks.iter().enumerate() {
                let p = PathBuf::from(b);
                let name = p.file_name().map_or(b.clone(), |n| n.to_string_lossy().into_owned());
                let r = side_item(ui, self.place == Place::Dir(p.clone()), icons::STAR, pal().accent, &name, None).on_hover_text(b);
                if r.clicked() {
                    acts.push(Act::Go(Place::Dir(p.clone())));
                }
                if r.middle_clicked() {
                    acts.push(Act::NewTab(Some(p.clone())));
                }
                r.context_menu(|ui| menu_item(ui, acts, icons::X, tr!("Lesezeichen entfernen", "Remove bookmark"), "", Act::Unbookmark(i)));
                self.drop_target(ui, &r, r.rect, &p, acts);
            }
            if !self.drives.is_empty() {
                section(ui, tr!("Geräte", "Devices"));
            }
            for d in &self.drives {
                self.device_item(ui, d, acts);
            }
            section(ui, tr!("Netzwerk", "Network"));
            for d in &self.netmounts {
                self.device_item(ui, d, acts);
            }
            let mut urls: Vec<(String, String)> = self.found.iter().map(|s| (s.name.clone(), s.url.clone())).collect();
            for u in &self.cfg.servers {
                if !urls.iter().any(|(_, x)| x == u) {
                    urls.push((u.clone(), u.clone()));
                }
            }
            for (name, url) in urls {
                let r = side_item(ui, false, icons::NETWORK, pal().accent, &name, None).on_hover_text(trf!("{url}\nKlicken zum Verbinden", "{url}\nClick to connect"));
                if r.clicked() {
                    // gefundene Server haben noch keine Freigabe im Pfad → im Dialog ergänzen lassen
                    acts.push(Act::ConnectDialog(url.clone()));
                }
                r.context_menu(|ui| {
                    menu_item(ui, acts, icons::PLUG, tr!("Verbinden", "Connect"), "", Act::Connect(url.clone()));
                });
            }
            if ui.add(egui::Button::new(RichText::new(ic(icons::PLUS, tr!("Mit Server verbinden", "Connect to server"))).color(pal().dim)).frame(false)).clicked() {
                acts.push(Act::ConnectDialog("smb://".into()));
            }
            section(ui, tr!("Tags", "Tags"));
            let counts = self.tags.counts();
            for d in &self.tags.defs {
                let t = &d.name;
                let on = self.place == Place::Tag(t.clone());
                let n = counts.get(t.as_str()).copied().unwrap_or(0);
                let r = side_item(ui, on, icons::CIRCLE, self.tags.color(t), t, (n > 0).then_some(n));
                if r.clicked() {
                    acts.push(Act::Go(Place::Tag(t.clone())));
                }
                r.context_menu(|ui| {
                    menu_item(ui, acts, icons::PENCIL_SIMPLE, tr!("Umbenennen", "Rename"), "", Act::RenameTag(t.clone()));
                    ui.horizontal(|ui| {
                        for c in store::COLORS {
                            let col = Color32::from_rgb(c[0], c[1], c[2]);
                            if dot_button(ui, col, d.color == c).clicked() {
                                acts.push(Act::TagColor(t.clone(), c));
                            }
                        }
                    });
                    ui.separator();
                    menu_item(ui, acts, icons::TRASH, tr!("Tag löschen", "Delete tag"), "", Act::DeleteTag(t.clone()));
                });
            }
            if ui.add(egui::Button::new(RichText::new(ic(icons::PLUS, tr!("Neuer Tag", "New tag"))).color(pal().dim)).frame(false)).clicked() {
                acts.push(Act::NewTag);
            }
            section(ui, tr!("Automatisierung", "Automation"));
            let state = if self.cfg.auto_rules { tr!("Auto an", "auto on") } else { tr!("Auto aus", "auto off") };
            let n = self.cfg.rules.iter().filter(|r| r.enabled).count();
            if side_item(ui, self.show_rules, icons::LIGHTNING, pal().accent, &trf!("Regeln ({n} aktiv)", "Rules ({n} active)"), None).clicked() {
                self.show_rules = !self.show_rules;
            }
            ui.label(RichText::new(format!("   {state}")).small().color(pal().dim));
        });
    }

    /// Laufwerk/Freigabe mit Füllstandsbalken; nicht eingehängte Laufwerke sind ausgegraut
    fn device_item(&self, ui: &mut Ui, d: &devices::Device, acts: &mut Vec<Act>) {
        let on = d.mount.as_ref().is_some_and(|m| self.place == Place::Dir(m.clone()));
        let h = if d.space.is_some() { 40.0 } else { 28.0 };
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
        let p = ui.painter();
        let bg = if on { pal().accent.gamma_multiply(0.3) } else if r.hovered() { tint(10) } else { Color32::TRANSPARENT };
        p.rect_filled(rect, R, bg);
        let y = rect.top() + 14.0;
        let col = if d.mount.is_some() { pal().text } else { pal().dim };
        p.text(pos2(rect.left() + 18.0, y), Align2::CENTER_CENTER, d.icon, FontId::proportional(ICON), pal().accent);
        let name_w = rect.width() - 42.0 - if d.space.is_some() { 64.0 } else { 0.0 };
        let name = elide(p, &d.name, &FontId::proportional(T_BODY), name_w);
        p.text(pos2(rect.left() + 34.0, y), Align2::LEFT_CENTER, name, FontId::proportional(T_BODY), col);
        let mut tip = d.mount.as_ref().map_or_else(|| tr!("Nicht eingehängt – klicken zum Einhängen", "Not mounted – click to mount").into(), |m| m.display().to_string());
        if let Some((total, free)) = d.space {
            let used = if total > 0 { 1.0 - free as f32 / total as f32 } else { 0.0 };
            p.text(pos2(rect.right() - 8.0, y), Align2::RIGHT_CENTER, fmt_size(free), FontId::proportional(T_SMALL), pal().dim);
            let bar = Rect::from_min_size(pos2(rect.left() + 34.0, rect.top() + 28.0), vec2(rect.width() - 42.0, 4.0));
            p.rect_filled(bar, R_SMALL, pal().widget);
            let fill = if used > 0.9 { pal().danger() } else { pal().accent };
            p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * used, 4.0)), R_SMALL, fill);
            tip = trf!("{tip}\n{} frei von {} ({:.0} % belegt)", "{tip}\n{} free of {} ({:.0} % used)", fmt_size(free), fmt_size(total), used * 100.0);
        }
        let r = r.on_hover_text(tip);
        match (&d.mount, &d.dev) {
            (Some(m), _) => {
                if r.clicked() {
                    acts.push(Act::Go(Place::Dir(m.clone())));
                }
                if r.middle_clicked() {
                    acts.push(Act::NewTab(Some(m.clone())));
                }
                self.drop_target(ui, &r, rect, m, acts);
            }
            (None, Some(dev)) if r.clicked() => acts.push(Act::Mount(dev.clone())),
            _ => {}
        }
        r.context_menu(|ui| {
            if let Some(m) = &d.mount {
                menu_item(ui, acts, icons::TABS, tr!("In neuem Tab öffnen", "Open in new tab"), "", Act::NewTab(Some(m.clone())));
                menu_item(ui, acts, icons::TERMINAL_WINDOW, tr!("Terminal hier öffnen", "Open terminal here"), "", Act::Terminal(m.clone(), false));
            }
            match (&d.mount, &d.dev) {
                (None, Some(dev)) => menu_item(ui, acts, icons::PLUG, tr!("Einhängen", "Mount"), "", Act::Mount(dev.clone())),
                (Some(m), Some(dev)) if m != Path::new("/") && !m.starts_with("/home") || d.removable => {
                    menu_item(ui, acts, icons::EJECT, tr!("Aushängen", "Unmount"), "", Act::Unmount(dev.clone()))
                }
                _ => {}
            }
        });
    }

    /// Zoom per Strg+Plus/Minus/0 in die Einstellungen übernehmen
    fn sync_zoom(&mut self, ctx: &egui::Context) {
        let z = ctx.zoom_factor();
        if let Some(e) = self.zoom_expect {
            if (z - e).abs() < 0.001 {
                self.zoom_expect = None;
            }
            return;
        }
        if (z - self.cfg.zoom).abs() > 0.001 {
            self.cfg.zoom = z;
            self.zoom_expect = Some(apply_theme(ctx, &self.cfg)); // begrenzt auf 70–200 %
            self.cfg.zoom = self.zoom_expect.unwrap_or(z);
            self.save_cfg();
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut changed = false;
        let mut zoom_live = false;
        let before_hidden = self.cfg.show_hidden;
        let cur = self.cur_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        egui::Window::new(tr!("Einstellungen", "Settings")).open(&mut open).default_width(460.0).resizable(false).show(ctx, |ui| {
            ui.heading(tr!("Darstellung", "Appearance"));
            ui.label(RichText::new(tr!("Farbschema", "Color scheme")).color(pal().dim));
            egui::Grid::new("themes").spacing([8.0, 8.0]).show(ui, |ui| {
                for (i, t) in store::Theme::ALL.into_iter().enumerate() {
                    let pl = t.palette();
                    let (rect, r) = ui.allocate_exact_size(vec2(100.0, 54.0), Sense::click());
                    let p = ui.painter();
                    p.rect_filled(rect, R, pl.bg);
                    p.rect_filled(Rect::from_min_size(rect.min, vec2(26.0, rect.height())), CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }, pl.side);
                    p.rect_filled(Rect::from_min_size(rect.min + vec2(34.0, 10.0), vec2(40.0, 6.0)), R_SMALL, pl.text);
                    p.rect_filled(Rect::from_min_size(rect.min + vec2(34.0, 22.0), vec2(28.0, 6.0)), R_SMALL, pl.accent);
                    p.text(pos2(rect.left() + 34.0, rect.bottom() - 10.0), Align2::LEFT_CENTER, t.name(), FontId::proportional(T_SMALL), pl.dim);
                    let sel = self.cfg.theme == t;
                    let stroke = if sel { Stroke::new(2.0, pal().accent) } else { Stroke::new(1.0, pal().line) };
                    p.rect_stroke(rect, R, stroke, egui::StrokeKind::Outside);
                    if r.on_hover_text(t.name()).clicked() && !sel {
                        self.cfg.theme = t;
                        changed = true;
                    }
                    if i % 4 == 3 {
                        ui.end_row();
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(tr!("Akzentfarbe", "Accent color"));
                if ui.selectable_label(self.cfg.accent.is_none(), tr!("Vom Farbschema", "From scheme")).clicked() && self.cfg.accent.is_some() {
                    self.cfg.accent = None;
                    changed = true;
                }
                let mut rgb = self.cfg.accent.unwrap_or_else(|| {
                    let a = self.cfg.theme.palette().accent;
                    [a.r(), a.g(), a.b()]
                });
                if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                    self.cfg.accent = Some(rgb);
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr!("Größe", "Size"));
                let r = ui.add(egui::Slider::new(&mut self.cfg.zoom, 0.8..=1.6).step_by(0.05).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)));
            // beim Ziehen sofort anzeigen, aber erst am Ende speichern
            zoom_live = r.changed();
            changed |= r.drag_stopped() || (r.changed() && !r.dragged());
            });
            changed |= ui.checkbox(&mut self.cfg.compact, tr!("Kompakte Zeilen", "Compact rows")).changed();
            changed |= ui.checkbox(&mut self.cfg.thumbnails, tr!("Vorschaubilder anzeigen", "Show thumbnails")).changed();
            ui.add_space(8.0);
            ui.heading(tr!("Verhalten", "Behavior"));
            changed |= ui.checkbox(&mut self.cfg.show_hidden, tr!("Versteckte Dateien anzeigen", "Show hidden files")).changed();
            changed |= ui.checkbox(&mut self.cfg.confirm_trash, tr!("Vor dem Verschieben in den Papierkorb nachfragen", "Ask before moving to trash")).changed();
            ui.label(RichText::new(tr!("Endgültiges Löschen fragt immer nach.", "Permanent deletion always asks.")).small().color(pal().dim));
            egui::Grid::new("behave").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label(tr!("Startordner", "Start folder"));
                ui.horizontal(|ui| {
                    changed |= ui.add(egui::TextEdit::singleline(&mut self.cfg.start_dir).hint_text(tr!("leer = persönlicher Ordner", "empty = home folder")).desired_width(220.0)).changed();
                    if ui.small_button(tr!("Aktueller", "Current")).clicked() && !cur.is_empty() {
                        self.cfg.start_dir = cur.clone();
                        changed = true;
                    }
                });
                ui.end_row();
                ui.label(tr!("Sprache", "Language"));
                let langs = [("", tr!("Wie das System", "Same as system")), ("de", "Deutsch"), ("en", "English")];
                let cur_lang = langs.iter().find(|l| l.0 == self.cfg.lang).map_or(langs[0].1, |l| l.1);
                egui::ComboBox::from_id_salt("lang").selected_text(cur_lang).show_ui(ui, |ui| {
                    for (code, name) in langs {
                        if ui.selectable_label(self.cfg.lang == code, name).clicked() {
                            self.cfg.lang = code.to_string();
                            changed = true;
                        }
                    }
                });
                ui.end_row();
                ui.label(tr!("Suchindex", "Search index"));
                let r = ui.checkbox(&mut self.cfg.search_index, tr!("Namen und Inhalte unter ~ erfassen – Suchen dort antworten sofort", "Index names and contents under ~ – searches there answer instantly"));
                if r.changed() {
                    self.index_on.store(self.cfg.search_index, std::sync::atomic::Ordering::Relaxed);
                    changed = true;
                }
                ui.end_row();
                ui.label(tr!("Terminal", "Terminal"));
                changed |= ui.add(egui::TextEdit::singleline(&mut self.cfg.terminal).hint_text(tr!("leer = automatisch (konsole, …)", "empty = automatic (konsole, …)")).desired_width(220.0)).changed();
                ui.end_row();
            });
            ui.add_space(8.0);
            ui.heading(tr!("Eigene Aktionen", "Custom actions"));
            ui.label(RichText::new(tr!("Erscheinen im Rechtsklick-Menü unter „Aktionen“. %f steht für die ausgewählten Dateien,\nder Befehl läuft mit sh im aktuellen Ordner, z. B.: gimp %f", "Shown in the right-click menu under “Actions”. %f stands for the selected files,\nthe command runs with sh in the current folder, e.g.: gimp %f")).small().color(pal().dim));
            let mut drop = None;
            egui::Grid::new("actions").num_columns(3).spacing([8.0, 4.0]).show(ui, |ui| {
                for (i, a) in self.cfg.actions.iter_mut().enumerate() {
                    changed |= ui.add(egui::TextEdit::singleline(&mut a.name).hint_text(tr!("Name", "Name")).desired_width(150.0)).changed();
                    changed |= ui.add(egui::TextEdit::singleline(&mut a.command).hint_text(tr!("Befehl", "Command")).desired_width(260.0)).changed();
                    if tool_button(ui, icons::TRASH, false, true, tr!("Aktion löschen", "Delete action")).clicked() {
                        drop = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = drop {
                self.cfg.actions.remove(i);
                changed = true;
            }
            if ui.button(ic(icons::PLUS, tr!("Aktion", "Action"))).clicked() {
                self.cfg.actions.push(store::UserAction::default());
                changed = true;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr!("Auf Standard zurücksetzen", "Reset to defaults")).on_hover_text(tr!("Nur Darstellung und Verhalten; Regeln bleiben", "Only appearance and behavior; rules are kept")).clicked() {
                    let d = Config::default();
                    let c = &mut self.cfg;
                    (c.theme, c.accent, c.zoom, c.compact, c.thumbnails, c.confirm_trash, c.start_dir, c.terminal) =
                        (d.theme, d.accent, d.zoom, d.compact, d.thumbnails, d.confirm_trash, d.start_dir, d.terminal);
                    changed = true;
                }
                if ui.button(tr!("Cache leeren", "Clear cache")).on_hover_text(tr!("Vorschaubilder und ausgelesenen Text löschen", "Delete thumbnails and extracted text")).clicked() {
                    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("patina");
                    self.status = match fs::remove_dir_all(&dir) {
                        Ok(()) => tr!("Cache geleert", "Cache cleared").into(),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => tr!("Cache war leer", "Cache was empty").into(),
                        Err(e) => format!("⚠ Cache: {e}"),
                    };
                }
            });
        });
        self.show_settings = open;
        if changed || zoom_live {
            self.zoom_expect = Some(apply_theme(ctx, &self.cfg));
        }
        if changed {
            i18n::set(&self.cfg.lang);
            self.places = places(); // Namen der Orte in der neuen Sprache
            self.save_cfg();
            if before_hidden != self.cfg.show_hidden {
                self.refresh();
            }
        }
    }

    fn central(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let bg = ui.interact(ui.max_rect(), ui.scope_id().with("bg"), Sense::click());
        if bg.clicked() {
            acts.push(Act::Deselect);
        }
        bg.context_menu(|ui| self.bg_menu(ui, acts));
        if self.look.view == View::Spalten && !self.searching() {
            if let Some(dir) = self.cur_dir() {
                return self.columns(ui, &dir, &bg, acts);
            }
        }
        if self.visible.is_empty() {
            let msg = if self.loading {
                tr!("Lädt …", "Loading …")
            } else if self.search.as_ref().is_some_and(|s| !s.done()) || self.query_changed.is_some() {
                tr!("Suche läuft …", "Searching …")
            } else if self.searching() {
                tr!("Keine Treffer", "No results")
            } else {
                tr!("Dieser Ordner ist leer", "This folder is empty")
            };
            ui.centered_and_justified(|ui| ui.label(RichText::new(msg).size(16.0).color(pal().dim)));
            return;
        }
        let mods = ui.input(|i| i.modifiers);
        let list = self.shown();
        let details = self.look.view == View::Details;
        if details {
            self.header(ui, acts);
        }
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let grid = self.look.view == View::Kacheln;
        let cols = if grid { ((ui.available_width() - 12.0) / TILE.x).floor().max(1.0) as usize } else { 1 };
        self.cols.set(cols);
        let row_h = if self.cfg.compact { 24.0 } else { 28.0 };
        let rh = if grid { TILE.y } else { row_h };
        let rows = self.visible.len().div_ceil(cols);
        let mut sa = egui::ScrollArea::vertical().auto_shrink([false; 2]);
        if let Some(i) = self.scroll_to {
            // nur so weit scrollen, bis die Zeile sichtbar ist
            let (off, h) = self.scroll.get();
            let y = (i / cols) as f32 * rh;
            let new = if y < off { y } else if y + rh > off + h { y + rh - h } else { off };
            sa = sa.vertical_scroll_offset(new.max(0.0));
        }
        let out = sa.show_rows(ui, rh, rows, |ui, range| {
            for r in range {
                if grid {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        for i in r * cols..((r + 1) * cols).min(self.visible.len()) {
                            let e = &list[self.visible[i]];
                            let (rect, resp) = ui.allocate_exact_size(TILE, Sense::click_and_drag());
                            self.paint_tile(ui, rect, &resp, e);
                            self.row_input(ui, &resp, i, e, mods, acts);
                        }
                    });
                } else {
                    let i = r;
                    let e = &list[self.visible[i]];
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click_and_drag());
                    if ui.is_rect_visible(rect) {
                        self.paint_row(ui, rect, &resp, e, details, i);
                    }
                    self.row_input(ui, &resp, i, e, mods, acts);
                }
            }
        });
        self.scroll.set((out.state.clamped_offset().y, out.inner_rect.height()));
        // Ablegen auf freie Fläche = in den aktuellen Ordner
        if let Some(d) = self.cur_dir() {
            if !acts.iter().any(|a| matches!(a, Act::Drop(..))) {
                if let Some(p) = bg.dnd_release_payload::<DragPaths>() {
                    let copy = ui.input(|i| i.modifiers.command);
                    acts.push(Act::Drop(p.0.clone(), d, copy));
                }
            }
        }
    }

    /// Inhalt eines anderen Ordners für die Spaltenansicht (Ordner zuerst, nach Name), 3 s zwischengespeichert
    fn col_entries(&self, dir: &Path) -> Vec<Entry> {
        let mut cache = self.col_cache.borrow_mut();
        if let Some((t, v)) = cache.get(dir).filter(|(t, _)| t.elapsed() < Duration::from_secs(3)) {
            let _ = t;
            return v.clone();
        }
        let mut v = fsops::list_dir(dir, self.cfg.show_hidden).unwrap_or_default();
        v.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
        cache.insert(dir.to_path_buf(), (Instant::now(), v.clone()));
        v
    }

    /// Miller-Spalten wie im Finder: links die Ordner auf dem Weg hierher, in der Mitte der aktuelle
    /// Ordner (volle Bedienung), rechts der Inhalt des markierten Unterordners
    fn columns(&self, ui: &mut Ui, dir: &Path, bg: &Response, acts: &mut Vec<Act>) {
        const W: f32 = 250.0;
        let home = dirs::home_dir().filter(|h| dir.starts_with(h));
        let mut chain: Vec<PathBuf> = dir.ancestors().take_while(|a| home.as_ref().is_none_or(|h| a.starts_with(h))).map(Path::to_path_buf).collect();
        chain.reverse(); // [Wurzel bzw. ~, …, aktueller Ordner]
        let next = match self.selected()[..] {
            [e] if e.is_dir => Some(e.path.clone()),
            _ => None,
        };
        let mods = ui.input(|i| i.modifiers);
        let row_h = if self.cfg.compact { 24.0 } else { 28.0 };
        let h = ui.available_height();
        let line = |ui: &mut Ui| {
            let (r, _) = ui.allocate_exact_size(vec2(1.0, h), Sense::hover());
            ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, pal().line));
        };
        // Spalte mit fremdem Ordner: Klick auf Ordner = dorthin, auf Datei = dorthin und markieren
        let other = |ui: &mut Ui, d: &Path, on: Option<&Path>, acts: &mut Vec<Act>| {
            let list = self.col_entries(d);
            ui.allocate_ui_with_layout(vec2(W, h), Layout::top_down(Align::Min), |ui| {
                ui.set_width(W);
                let mut sa = egui::ScrollArea::vertical().id_salt(("col", d)).auto_shrink([false; 2]);
                // einmal zum Ordner auf dem Weg scrollen, danach scrollt der Nutzer selbst
                let once = egui::Id::unique(("col-scrolled", d, on));
                if let Some(i) = on.and_then(|o| list.iter().position(|e| e.path == o)).filter(|_| !ui.ctx().data(|m| m.get_temp::<bool>(once).is_some())) {
                    ui.ctx().data_mut(|m| m.insert_temp(once, true));
                    sa = sa.vertical_scroll_offset((i as f32 * row_h - h / 3.0).max(0.0));
                }
                sa.show_rows(ui, row_h, list.len(), |ui, range| {
                    for e in &list[range] {
                        let (rect, resp) = ui.allocate_exact_size(vec2(W, row_h), Sense::click_and_drag());
                        let hit = on == Some(e.path.as_path());
                        let bgc = if hit { pal().accent.gamma_multiply(0.2) } else if resp.hovered() { tint(10) } else { Color32::TRANSPARENT };
                        let p = ui.painter_at(rect);
                        p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), R, bgc);
                        let (ic, col) = icon(e);
                        let y = rect.center().y;
                        p.text(pos2(rect.left() + 20.0, y), Align2::CENTER_CENTER, ic, fill_font(18.0), col);
                        let f = FontId::proportional(T_BODY);
                        p.text(pos2(rect.left() + 36.0, y), Align2::LEFT_CENTER, elide(&p, &e.name, &f, W - 60.0), f, pal().text);
                        if e.is_dir {
                            p.text(pos2(rect.right() - 12.0, y), Align2::RIGHT_CENTER, icons::CARET_RIGHT, FontId::proportional(T_SMALL), pal().dim);
                            self.drop_target(ui, &resp, rect, &e.path, acts);
                        }
                        if resp.dragged() {
                            resp.dnd_set_drag_payload(DragPaths(vec![e.path.clone()]));
                        }
                        if resp.clicked() {
                            if e.is_dir {
                                acts.push(Act::Go(Place::Dir(e.path.clone())));
                            } else {
                                acts.push(Act::Go(Place::Dir(d.to_path_buf())));
                                acts.push(Act::Select(e.path.clone()));
                            }
                        } else if resp.double_clicked() && !e.is_dir {
                            acts.push(Act::Open(e.path.clone(), false));
                        }
                    }
                });
            });
            line(ui);
        };
        let list = self.shown();
        egui::ScrollArea::horizontal().id_salt("miller").stick_to_right(true).auto_shrink([false; 2]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for w in chain.windows(2) {
                    other(ui, &w[0], Some(&w[1]), acts);
                }
                // aktueller Ordner: wie die Listenansicht
                ui.allocate_ui_with_layout(vec2(W, h), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(W);
                    let mut sa = egui::ScrollArea::vertical().id_salt(("col-cur", dir)).auto_shrink([false; 2]);
                    if let Some(i) = self.scroll_to {
                        let (off, vh) = self.scroll.get();
                        let y = i as f32 * row_h;
                        let new = if y < off { y } else if y + row_h > off + vh { y + row_h - vh } else { off };
                        sa = sa.vertical_scroll_offset(new.max(0.0));
                    }
                    let out = sa.show_rows(ui, row_h, self.visible.len(), |ui, range| {
                        for i in range {
                            let e = &list[self.visible[i]];
                            let (rect, resp) = ui.allocate_exact_size(vec2(W, row_h), Sense::click_and_drag());
                            if ui.is_rect_visible(rect) {
                                self.paint_row(ui, rect, &resp, e, false, i);
                                if e.is_dir {
                                    ui.painter().text(pos2(rect.right() - 12.0, rect.center().y), Align2::RIGHT_CENTER, icons::CARET_RIGHT, FontId::proportional(T_SMALL), pal().dim);
                                }
                            }
                            self.row_input(ui, &resp, i, e, mods, acts);
                        }
                    });
                    self.scroll.set((out.state.clamped_offset().y, out.inner_rect.height()));
                    if self.visible.is_empty() {
                        ui.label(RichText::new(tr!("Leer", "Empty")).color(pal().dim));
                    }
                });
                line(ui);
                if let Some(n) = &next {
                    other(ui, n, None, acts);
                }
            });
        });
        // Ablegen auf freie Fläche = in den aktuellen Ordner
        if !acts.iter().any(|a| matches!(a, Act::Drop(..))) {
            if let Some(p) = bg.dnd_release_payload::<DragPaths>() {
                let copy = ui.input(|i| i.modifiers.command);
                acts.push(Act::Drop(p.0.clone(), dir.to_path_buf(), copy));
            }
        }
    }

    fn header(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        let date_l = rect.right() - 12.0 - COL_DATE;
        let type_l = date_l - COL_TYPE;
        let size_l = type_l - COL_SIZE;
        let cols = [
            (SortKey::Name, tr!("Name", "Name"), rect.left() + 12.0, size_l, Align2::LEFT_CENTER),
            (SortKey::Groesse, tr!("Größe", "Size"), size_l, type_l - 12.0, Align2::RIGHT_CENTER),
            (SortKey::Typ, tr!("Typ", "Type"), type_l, date_l, Align2::LEFT_CENTER),
            (SortKey::Geaendert, tr!("Geändert", "Modified"), date_l, rect.right(), Align2::LEFT_CENTER),
        ];
        for (k, label, l, r, align) in cols {
            let cell = Rect::from_x_y_ranges(l..=r, rect.y_range());
            let resp = ui.interact(cell, ui.scope_id().with(label), Sense::click());
            let arrow = match (self.look.sort == k, self.look.asc) {
                (true, true) => format!(" {}", icons::CARET_UP),
                (true, false) => format!(" {}", icons::CARET_DOWN),
                _ => String::new(),
            };
            let x = if align == Align2::LEFT_CENTER { l } else { r };
            let col = if resp.hovered() { pal().text } else { pal().dim };
            ui.painter().text(pos2(x, rect.center().y), align, format!("{label}{arrow}"), FontId::proportional(T_SMALL), col);
            if resp.clicked() {
                acts.push(Act::Sort(k));
            }
        }
        ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, pal().line));
    }

    fn thumb(&self, e: &Entry) -> Option<egui::TextureHandle> {
        if self.cfg.thumbnails {
            self.thumbs.borrow_mut().get(e)
        } else {
            None
        }
    }

    fn row_bg(&self, e: &Entry, resp: &Response) -> Color32 {
        if self.sel.contains(&e.path) {
            pal().accent.gamma_multiply(0.35)
        } else if resp.hovered() {
            tint(10)
        } else {
            Color32::TRANSPARENT
        }
    }

    fn paint_row(&self, ui: &Ui, rect: Rect, resp: &Response, e: &Entry, details: bool, i: usize) {
        let p = ui.painter_at(rect);
        let mut bg = self.row_bg(e, resp);
        if bg == Color32::TRANSPARENT && details && i % 2 == 1 {
            bg = tint(3);
        }
        p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), R, bg);
        let y = rect.center().y;
        if let Some(tex) = self.thumb(e) {
            let r = fit(tex.size_vec2(), Rect::from_center_size(pos2(rect.left() + 22.0, y), vec2(22.0, 22.0)));
            p.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            let (ic, icol) = icon(e);
            p.text(pos2(rect.left() + 22.0, y), Align2::CENTER_CENTER, ic, fill_font(20.0), icol);
        }
        let name_right = if details { rect.right() - 12.0 - COL_DATE - COL_TYPE - COL_SIZE - 8.0 } else { rect.right() };
        let np = p.with_clip_rect(Rect::from_x_y_ranges(rect.left()..=name_right, rect.y_range()));
        let g = np.layout_no_wrap(e.name.clone(), FontId::proportional(T_BODY), pal().text);
        let mut x = rect.left() + 40.0;
        np.galley(pos2(x, y - g.size().y / 2.0), g.clone(), pal().text);
        x += g.size().x + 10.0;
        for t in self.tags.get(&e.path) {
            np.circle_filled(pos2(x + 4.0, y), 4.5, self.tags.color(t));
            x += 12.0;
        }
        if let Some(code) = self.git.get(&e.name).filter(|_| e.extra.is_none()) {
            np.text(pos2(x + 4.0, y), Align2::LEFT_CENTER, code, FontId::monospace(T_SMALL), git_color(code));
        }
        if let Some(extra) = &e.extra {
            np.text(pos2(x + 4.0, y), Align2::LEFT_CENTER, extra, FontId::proportional(T_SMALL), pal().dim);
        }
        if details {
            let date_l = rect.right() - 12.0 - COL_DATE;
            let type_l = date_l - COL_TYPE;
            let f = FontId::proportional(T_BODY);
            if !e.is_dir {
                p.text(pos2(type_l - 12.0, y), Align2::RIGHT_CENTER, fmt_size(e.size), f.clone(), pal().dim);
            }
            let typ = if e.is_dir { tr!("Ordner", "Folder").to_string() } else { e.ext().to_uppercase() };
            p.text(pos2(type_l, y), Align2::LEFT_CENTER, typ, f.clone(), pal().dim);
            p.text(pos2(date_l, y), Align2::LEFT_CENTER, fmt_time(e.modified), f, pal().dim);
        }
    }

    fn paint_tile(&self, ui: &Ui, rect: Rect, resp: &Response, e: &Entry) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let p = ui.painter_at(rect);
        p.rect_filled(rect.shrink(4.0), R_LARGE, self.row_bg(e, resp));
        let cx = rect.center().x;
        let area = Rect::from_min_max(pos2(rect.left() + 12.0, rect.top() + 10.0), pos2(rect.right() - 12.0, rect.top() + 84.0));
        if let Some(tex) = self.thumb(e) {
            egui::Image::new(&tex).corner_radius(R).paint_at(ui, fit(tex.size_vec2(), area));
        } else {
            let (ic, icol) = icon(e);
            p.text(area.center(), Align2::CENTER_CENTER, ic, fill_font(56.0), icol);
        }
        let f = FontId::proportional(T_BODY);
        let name = elide(&p, &e.name, &f, rect.width() - 14.0);
        p.text(pos2(cx, rect.top() + 98.0), Align2::CENTER_CENTER, name, f, pal().text);
        if let Some(code) = self.git.get(&e.name).filter(|_| e.extra.is_none()) {
            p.text(pos2(rect.right() - 12.0, rect.top() + 12.0), Align2::RIGHT_TOP, code, FontId::monospace(T_SMALL), git_color(code));
        }
        let tags = self.tags.get(&e.path);
        let mut x = cx - (tags.len() as f32 * 12.0) / 2.0 + 6.0;
        for t in tags {
            p.circle_filled(pos2(x, rect.top() + 114.0), 4.5, self.tags.color(t));
            x += 12.0;
        }
    }

    fn row_input(&self, ui: &Ui, resp: &Response, i: usize, e: &Entry, mods: Modifiers, acts: &mut Vec<Act>) {
        if resp.drag_started() && !self.sel.contains(&e.path) {
            acts.push(Act::Click(i, Modifiers::NONE));
        }
        if resp.dragged() {
            let paths = if self.sel.contains(&e.path) { self.sel_paths() } else { vec![e.path.clone()] };
            resp.dnd_set_drag_payload(DragPaths(paths));
        }
        if e.is_dir {
            self.drop_target(ui, resp, resp.rect, &e.path, acts);
            // nicht resp.middle_clicked(): das hängt an der Klickerkennung des Zeilen-Drags
            if resp.contains_pointer() && ui.input(|i| i.pointer.button_released(PointerButton::Middle)) {
                acts.push(Act::NewTab(Some(e.path.clone())));
            }
        }
        if resp.double_clicked() {
            acts.push(Act::Open(e.path.clone(), e.is_dir));
        } else if resp.clicked() {
            acts.push(Act::Click(i, mods));
        }
        if resp.secondary_clicked() && !self.sel.contains(&e.path) {
            acts.push(Act::Click(i, Modifiers::NONE));
        }
        if let Some(name) = resp.hovered().then_some(e.extra.as_ref()).flatten() {
            resp.clone().on_hover_text(format!("{}\n{name}", e.path.display()));
        }
        resp.context_menu(|ui| self.item_menu(ui, acts));
    }

    fn item_menu(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        ui.set_min_width(210.0);
        let sel = self.selected();
        let one = sel.len() == 1;
        if self.in_trash() {
            menu_item(ui, acts, icons::RECYCLE, tr!("Wiederherstellen", "Restore"), "", Act::Restore);
        }
        menu_item(ui, acts, icons::ARROW_SQUARE_OUT, tr!("Öffnen", "Open"), tr!("Enter", "Enter"), Act::OpenSel);
        if let Some(f) = sel.iter().find(|e| !e.is_dir) {
            ui.menu_button(ic(icons::ARROW_SQUARE_OUT, tr!("Öffnen mit", "Open with")), |ui| {
                // erst beim Aufklappen nachsehen, dann merken, solange das Menü offen ist
                let mut cache = self.open_with.borrow_mut();
                let list = cache.entry(f.path.clone()).or_insert_with(|| {
                    apps::mime_of(&f.path).map(|m| apps::for_mime(&m)).unwrap_or_default()
                });
                if list.is_empty() {
                    ui.label(RichText::new(tr!("Keine passenden Programme", "No matching programs")).color(pal().dim));
                }
                for a in list.iter() {
                    menu_item(ui, acts, "", &a.name, "", Act::OpenWith(a.exec.clone()));
                }
            });
        }
        if one && sel[0].is_dir {
            menu_item(ui, acts, icons::TABS, tr!("In neuem Tab öffnen", "Open in new tab"), "", Act::NewTab(Some(sel[0].path.clone())));
            menu_item(ui, acts, icons::STAR, tr!("Als Lesezeichen", "Add to bookmarks"), "", Act::Bookmark(sel[0].path.clone()));
        }
        if one && (self.searching() || matches!(self.place, Place::Tag(_) | Place::Recent)) {
            menu_item(ui, acts, icons::FOLDER_OPEN, tr!("Im Ordner anzeigen", "Show in folder"), "", Act::Reveal);
        }
        ui.separator();
        menu_item(ui, acts, icons::COPY, tr!("Kopieren", "Copy"), tr!("Strg+C", "Ctrl+C"), Act::Copy);
        menu_item(ui, acts, icons::SCISSORS, tr!("Ausschneiden", "Cut"), tr!("Strg+X", "Ctrl+X"), Act::Cut);
        if self.cur_dir().is_some() {
            menu_item(ui, acts, icons::CLIPBOARD, tr!("Einfügen", "Paste"), tr!("Strg+V", "Ctrl+V"), Act::Paste);
        }
        if let Some(d) = self.split_dir() {
            menu_item(ui, acts, icons::ARROWS_LEFT_RIGHT, tr!("In andere Hälfte kopieren", "Copy to other side"), "", Act::Drop(self.sel_paths(), d.clone(), true));
            menu_item(ui, acts, icons::ARROWS_LEFT_RIGHT, tr!("In andere Hälfte verschieben", "Move to other side"), "", Act::Drop(self.sel_paths(), d, false));
        }
        if one {
            menu_item(ui, acts, icons::PENCIL_SIMPLE, tr!("Umbenennen", "Rename"), "F2", Act::Rename);
        }
        ui.separator();
        ui.menu_button(ic(icons::PACKAGE, tr!("Packen", "Packing")), |ui| {
            for (label, ext) in fsops::PACK_FORMATS {
                menu_item(ui, acts, "", &trf!("Als {label}", "As {label}"), "", Act::Pack(ext));
            }
        });
        if one && !sel[0].is_dir && fsops::is_archive(&sel[0].name) {
            menu_item(ui, acts, icons::FOLDER_OPEN, tr!("Hier entpacken", "Extract here"), "", Act::Unpack);
        }
        ui.separator();
        ui.menu_button(ic(icons::TAG, tr!("Tags", "Tags")), |ui| {
            for d in &self.tags.defs {
                let on = !sel.is_empty() && sel.iter().all(|e| self.tags.get(&e.path).contains(&d.name));
                let text = RichText::new(ic(icons::CIRCLE, &d.name)).color(self.tags.color(&d.name));
                if ui.selectable_label(on, text).clicked() {
                    acts.push(Act::Tag(d.name.clone()));
                    ui.close();
                }
            }
            ui.separator();
            menu_item(ui, acts, icons::PLUS, tr!("Neuer Tag …", "New tag …"), "", Act::NewTag);
        });
        ui.separator();
        if one {
            let p = &sel[0].path;
            menu_item(ui, acts, icons::TERMINAL_WINDOW, tr!("Im Terminal öffnen", "Open in terminal"), "", Act::Terminal(p.clone(), false));
            let tip = if sel[0].is_dir { tr!("Root-Shell in diesem Ordner", "Root shell in this folder") } else { tr!("Datei mit sudoedit bearbeiten", "Edit file with sudoedit") };
            if ui.button(ic(icons::LOCK, tr!("Mit sudo öffnen", "Open with sudo"))).on_hover_text(tip).clicked() {
                acts.push(Act::Terminal(p.clone(), true));
                ui.close();
            }
        }
        ui.menu_button(ic(icons::PAPER_PLANE_TILT, tr!("Senden an", "Send to")), |ui| {
            menu_item(ui, acts, icons::ENVELOPE, "E-Mail", "", Act::Mail);
            let mut cache = self.kde_devices.borrow_mut();
            // im Hintergrund fragen: kdeconnect-cli kann Sekunden brauchen
            if cache.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(30)) {
                let old = cache.take().map(|c| c.1).unwrap_or_default();
                *cache = Some((Instant::now(), old));
                let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
                thread::spawn(move || {
                    let out = fsops::run_output(std::process::Command::new("kdeconnect-cli").args(["-a", "--id-name-only"]), 5);
                    let devs = out
                        .unwrap_or_default()
                        .lines()
                        .filter_map(|l| l.split_once(' ').map(|(id, n)| (id.to_string(), n.to_string())))
                        .collect();
                    let _ = tx.send(Msg::Kde(devs));
                    ctx.request_repaint();
                });
            }
            for (id, name) in cache.as_ref().map(|c| &c.1).into_iter().flatten() {
                menu_item(ui, acts, icons::DEVICE_MOBILE, name, "", Act::KdeConnect(id.clone()));
            }
        });
        if !self.cfg.actions.is_empty() {
            ui.menu_button(ic(icons::LIGHTNING, tr!("Aktionen", "Actions")), |ui| {
                for (i, a) in self.cfg.actions.iter().enumerate() {
                    menu_item(ui, acts, "", &a.name, "", Act::RunAction(i));
                }
            });
        }
        menu_item(ui, acts, icons::LINK, tr!("Pfad kopieren", "Copy path"), "", Act::CopyPath);
        menu_item(ui, acts, icons::TRASH, tr!("In den Papierkorb", "Move to trash"), tr!("Entf", "Del"), Act::Trash);
        menu_item(ui, acts, icons::WARNING, tr!("Endgültig löschen", "Delete permanently"), tr!("Umschalt+Entf", "Shift+Del"), Act::Delete);
        ui.separator();
        menu_item(ui, acts, icons::INFO, tr!("Eigenschaften", "Properties"), tr!("Alt+Enter", "Alt+Enter"), Act::Properties);
    }

    fn bg_menu(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        ui.set_min_width(200.0);
        if let Some(d) = self.cur_dir() {
            menu_item(ui, acts, icons::FOLDER_PLUS, tr!("Neuer Ordner", "New Folder"), tr!("Strg+Umschalt+N", "Ctrl+Shift+N"), Act::NewFolder);
            menu_item(ui, acts, icons::TERMINAL_WINDOW, tr!("Terminal hier öffnen", "Open terminal here"), "", Act::Terminal(d.clone(), false));
            menu_item(ui, acts, icons::LOCK, tr!("Root-Terminal hier öffnen", "Open root terminal here"), "", Act::Terminal(d.clone(), true));
            menu_item(ui, acts, icons::CLIPBOARD, tr!("Einfügen", "Paste"), tr!("Strg+V", "Ctrl+V"), Act::Paste);
            if self.in_trash() {
                menu_item(ui, acts, icons::TRASH, tr!("Papierkorb leeren", "Empty trash"), "", Act::EmptyTrash);
            }
            ui.separator();
            menu_item(ui, acts, icons::STAR, tr!("Ordner als Lesezeichen", "Bookmark folder"), "", Act::Bookmark(d.clone()));
            menu_item(ui, acts, icons::FUNNEL, tr!("Filtern", "Filter"), tr!("Strg+I", "Ctrl+I"), Act::ToggleFilter);
            menu_item(ui, acts, icons::COPY_SIMPLE, tr!("Duplikate suchen", "Find duplicates"), "", Act::FindDups);
            menu_item(ui, acts, icons::CHART_PIE, tr!("Speicherbelegung", "Disk usage"), "", Act::Usage(d.clone()));
            if self.split_dir().is_some() {
                menu_item(ui, acts, icons::SCALES, tr!("Mit anderer Hälfte vergleichen", "Compare with other side"), "", Act::Compare);
            }
            if self.archives.keys().any(|c| d.starts_with(c)) {
                menu_item(ui, acts, icons::FLOPPY_DISK, tr!("Änderungen ins Archiv schreiben", "Write changes to archive"), "", Act::Repack);
            }
            menu_item(ui, acts, icons::INFO, tr!("Eigenschaften", "Properties"), tr!("Alt+Enter", "Alt+Enter"), Act::Properties);
            ui.separator();
        }
        menu_item(ui, acts, icons::CHECK_SQUARE, tr!("Alles auswählen", "Select all"), tr!("Strg+A", "Ctrl+A"), Act::SelectAll);
        menu_item(ui, acts, icons::ARROWS_CLOCKWISE, tr!("Aktualisieren", "Refresh"), "F5", Act::Refresh);
        menu_item(
            ui,
            acts,
            icons::EYE,
            if self.cfg.show_hidden { tr!("Versteckte ausblenden", "Hide hidden files") } else { tr!("Versteckte anzeigen", "Show hidden files") },
            tr!("Strg+H", "Ctrl+H"),
            Act::ToggleHidden,
        );
    }

    /// Vorschau der ausgewählten Datei: Bild, Angaben, Textanfang. `big` = Schnellansicht.
    fn preview_ui(&self, ui: &mut Ui, big: bool) {
        let sel = self.selected();
        let Some(e) = sel.first() else {
            // wie Dolphins Informationsleiste: ohne Auswahl den aktuellen Ort beschreiben
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                let icon = match &self.place {
                    Place::Dir(_) => icons::FOLDER_OPEN,
                    Place::Tag(_) => icons::TAG,
                    Place::Recent => icons::CLOCK_COUNTER_CLOCKWISE,
                };
                ui.label(RichText::new(icon).font(fill_font(72.0)).color(Color32::from_rgb(61, 174, 233)));
                ui.add(egui::Label::new(RichText::new(place_title(&self.place)).strong().size(T_TITLE)).wrap());
            });
            ui.add_space(6.0);
            let list = self.shown();
            let dirs = self.visible.iter().filter(|&&i| list.get(i).is_some_and(|e| e.is_dir)).count();
            let files = self.visible.len() - dirs;
            let size: u64 = self.visible.iter().filter_map(|&i| list.get(i)).filter(|e| !e.is_dir).map(|e| e.size).sum();
            egui::Grid::new("place-info").num_columns(2).show(ui, |ui| {
                for (k, v) in [(tr!("Ordner", "Folders"), dirs.to_string()), (tr!("Dateien", "Files"), files.to_string()), (tr!("Größe", "Size"), fmt_size(size))] {
                    ui.label(RichText::new(k).color(pal().dim));
                    ui.label(v);
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
            ui.label(RichText::new(tr!("Datei auswählen, um sie hier anzusehen.", "Select a file to preview it here.")).small().color(pal().dim));
            return;
        };
        let v = self.preview.as_ref().filter(|v| v.path == e.path);
        let max_h = if big { ui.available_height() - 150.0 } else { 320.0 };
        if let Some(t) = v.and_then(|v| v.img.as_ref()) {
            let sz = t.size_vec2();
            let s = (ui.available_width() / sz.x).min(max_h / sz.y).min(if big { 2.0 } else { 1.0 });
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(sz * s, Sense::hover());
                ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            });
        } else if v.is_some_and(|v| v.loading) {
            ui.vertical_centered(|ui| ui.spinner());
        } else {
            let (i, c) = icon(e);
            ui.vertical_centered(|ui| ui.label(RichText::new(i).font(fill_font(72.0)).color(c)));
        }
        ui.add_space(6.0);
        ui.add(egui::Label::new(RichText::new(&e.name).strong().size(T_TITLE)).wrap());
        egui::Grid::new("preview-info").num_columns(2).show(ui, |ui| {
            let mut line = |k: &str, val: String| {
                ui.label(RichText::new(k).color(pal().dim));
                ui.label(val);
                ui.end_row();
            };
            line(tr!("Art", "Kind"), if e.is_dir { tr!("Ordner", "Folder").into() } else { e.ext().to_uppercase() });
            if !e.is_dir {
                line(tr!("Größe", "Size"), fmt_size(e.size));
            }
            line(tr!("Geändert", "Modified"), fmt_time(e.modified));
            if let Some((w, h)) = v.and_then(|v| v.dims) {
                line(tr!("Abmessungen", "Dimensions"), format!("{w} × {h}"));
            }
            if let Some(m) = v.and_then(|v| v.mode) {
                line(tr!("Rechte", "Permissions"), mode_str(m));
            }
            if sel.len() > 1 {
                line(tr!("Auswahl", "Selection"), format!("{} Elemente", sel.len()));
            }
        });
        if let Some(t) = v.and_then(|v| v.text.as_ref()) {
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(t).monospace().size(T_SMALL)).wrap());
            });
        }
        if big {
            ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                ui.label(RichText::new(tr!("Pfeiltasten blättern · Leertaste oder Esc schließen", "Arrow keys browse · Space or Esc closes")).color(pal().dim));
            });
        }
    }

    fn filter_bar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some(f) = &mut self.filter else { return };
        ui.horizontal(|ui| {
            ui.label(RichText::new(ic(icons::FUNNEL, tr!("Filter:", "Filter:"))).color(pal().dim));
            let r = ui.add(egui::TextEdit::singleline(f).id(egui::Id::unique("filter")).hint_text(tr!("Teil des Namens", "Part of the name")).desired_width(260.0));
            if r.changed() {
                self.dirty = true;
            }
            if tool_button(ui, icons::X, false, true, tr!("Filter schließen (Strg+I)", "Close filter (Ctrl+I)")).clicked() {
                acts.push(Act::ToggleFilter);
            }
        });
    }

    fn status_bar(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let sel = self.selected();
            let n = self.visible.len();
            ui.label(RichText::new(format!("{n} {}", if n == 1 { tr!("Element", "item") } else { tr!("Elemente", "items") })).color(pal().dim));
            if !sel.is_empty() {
                let size: u64 = sel.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
                ui.label(RichText::new(trf!("· {} ausgewählt ({})", "· {} selected ({})", sel.len(), fmt_size(size))).color(pal().dim));
            }
            if let Some(s) = &self.search {
                let more = if s.done() { "" } else { tr!(" – suche …", " – searching …") };
                ui.label(RichText::new(format!("· {} Treffer{more}", self.hits.len())).color(pal().accent));
            }
            if let Some(pr) = self.ops.first() {
                let (done, total) = (pr.done.load(Relaxed), pr.total.load(Relaxed));
                if total > 0 {
                    let f = done as f32 / total as f32;
                    let text = format!("{} / {}", fmt_size(done), fmt_size(total));
                    ui.add(egui::ProgressBar::new(f).desired_width(220.0).text(text));
                }
                if ui.small_button(ic(icons::X, tr!("Abbrechen", "Cancel"))).on_hover_text(tr!("Nach der aktuellen Datei abbrechen", "Stop after the current file")).clicked() {
                    pr.cancel.store(true, Relaxed);
                }
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            if self.loading || self.busy > 0 || self.rules_running || self.search.as_ref().is_some_and(|s| !s.done()) {
                ui.spinner();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match self.status.strip_prefix('⚠') {
                    Some(msg) => ui.label(RichText::new(ic(icons::WARNING, msg.trim_start())).color(pal().danger())),
                    None => ui.label(RichText::new(&self.status).color(pal().dim)),
                };
            });
        });
    }

    /// Verlässt ein Ziehen das Fenster, übernimmt der Compositor: Ablegen geht dann in jedem Programm
    fn drag_out(&self, ctx: &egui::Context) {
        let (Some(dnd), Some(p)) = (&self.dnd, egui::DragAndDrop::payload::<DragPaths>(ctx)) else { return };
        let outside = ctx.input(|i| i.pointer.latest_pos()).is_none_or(|pos| !ctx.content_rect().shrink(2.0).contains(pos));
        if outside && ctx.input(|i| i.pointer.primary_down()) {
            egui::DragAndDrop::clear_payload(ctx);
            dnd.start(&p.0);
        }
    }

    fn drag_overlay(&self, ctx: &egui::Context) {
        let external = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let text = match egui::DragAndDrop::payload::<DragPaths>(ctx) {
            Some(p) => {
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                let copy = ctx.input(|i| i.modifiers.command);
                match (p.0.len(), copy) {
                    (n, true) => trf!("{n} Element(e) kopieren", "Copy {n} item(s)"),
                    (n, false) => trf!("{n} Element(e) verschieben  (Strg = kopieren)", "Move {n} item(s)  (Ctrl = copy)"),
                }
            }
            None if external && self.cur_dir().is_some() => tr!("Hier ablegen zum Kopieren", "Drop here to copy").into(),
            None => return,
        };
        let Some(pos) = ctx.pointer_hover_pos().or(ctx.pointer_interact_pos()) else { return };
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drag")));
        let g = painter.layout_no_wrap(text, FontId::proportional(T_BODY), pal().text);
        let r = Rect::from_min_size(pos + vec2(16.0, 16.0), g.size() + vec2(16.0, 10.0));
        painter.rect_filled(r, R, pal().accent.gamma_multiply(0.9));
        painter.galley(r.min + vec2(8.0, 5.0), g, pal().text);
    }

    fn dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.dialog else { return };
        let count = |p: &[PathBuf]| match p {
            [one] => format!("„{}“", one.file_name().unwrap_or_default().to_string_lossy()),
            _ => trf!("{} Elemente", "{} items", p.len()),
        };
        // (Titel, Frage bei Rückfragen, Text des OK-Knopfs)
        let (title, question, ok_label) = match &d.kind {
            DialogKind::Rename(_) => (tr!("Umbenennen", "Rename"), None, "OK"),
            DialogKind::NewFolder(_) => (tr!("Neuer Ordner", "New Folder"), None, "OK"),
            DialogKind::NewTag(_) => (tr!("Neuer Tag", "New tag"), None, tr!("Anlegen", "Create")),
            DialogKind::RenameTag(_) => (tr!("Tag umbenennen", "Rename tag"), None, "OK"),
            DialogKind::Connect => (tr!("Mit Server verbinden", "Connect to server"), None, tr!("Verbinden", "Connect")),
            DialogKind::Trash(p) => {
                (tr!("In den Papierkorb", "Move to trash"), Some(trf!("{} in den Papierkorb verschieben?", "Move {} to the trash?", count(p))), tr!("In den Papierkorb", "Move to trash"))
            }
            DialogKind::Delete(p) => (
                tr!("Endgültig löschen", "Delete permanently"),
                Some(trf!("{} endgültig löschen?\nDas kann nicht rückgängig gemacht werden.", "Permanently delete {}?\nThis cannot be undone.", count(p))),
                tr!("Endgültig löschen", "Delete permanently"),
            ),
            DialogKind::Conflict(_, _, _, n) => (
                tr!("Dateien existieren schon", "Files already exist"),
                Some(trf!("{n} Element(e) gibt es im Ziel schon. Was soll passieren?", "{n} item(s) already exist in the target. What should happen?")),
                "",
            ),
            DialogKind::SaveArchive(_, a, _) => (
                tr!("Archiv geändert", "Archive changed"),
                Some(trf!(
                    "In „{}“ wurde etwas geändert.\nÄnderungen ins Archiv schreiben? Die alte Fassung kommt in den Papierkorb.", "Something was changed in “{}”.\nWrite the changes to the archive? The old version goes to the trash.",
                    a.file_name().unwrap_or_default().to_string_lossy()
                )),
                tr!("Speichern", "Save"),
            ),
            DialogKind::DeleteTag(t) => (
                tr!("Tag löschen", "Delete tag"),
                Some(trf!("Tag „{t}“ löschen? Er wird von {} Element(en) entfernt,\ndie Dateien selbst bleiben erhalten.", "Delete tag “{t}”? It will be removed from {} item(s);\nthe files themselves are kept.", self.tags.count(t))),
                tr!("Tag löschen", "Delete tag"),
            ),
        };
        let danger = matches!(d.kind, DialogKind::Delete(_));
        let (mut ok, mut cancel) = (false, false);
        let conflict = matches!(d.kind, DialogKind::Conflict(..));
        let save_arch = matches!(d.kind, DialogKind::SaveArchive(..));
        let mut choice = None;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                match &question {
                    Some(q) => {
                        ui.label(q);
                        ok = ui.input(|i| i.key_pressed(Key::Enter));
                    }
                    None => {
                        if matches!(d.kind, DialogKind::Connect) {
                            ui.label(RichText::new(tr!("z. B. smb://nas/freigabe, sftp://user@server/ oder ftp://fritz.box/\nAnmeldedaten fragt KDE bei Bedarf ab.", "e.g. smb://nas/share, sftp://user@server/ or ftp://fritz.box/\nKDE asks for credentials when needed.")).color(pal().dim));
                        }
                        let r = ui.add(egui::TextEdit::singleline(&mut d.text).desired_width(320.0));
                        if d.focus {
                            r.request_focus();
                            d.focus = false;
                        }
                        ok = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    }
                }
                // Esc verwirft keine Archiv-Änderungen
                cancel = ui.input(|i| i.key_pressed(Key::Escape)) && !save_arch;
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if conflict {
                        ok = false; // Enter wählt hier nichts aus
                        for (label, m) in [
                            (tr!("Beide behalten", "Keep both"), fsops::OnConflict::Rename),
                            (tr!("Ersetzen", "Replace"), fsops::OnConflict::Replace),
                            (tr!("Überspringen", "Skip"), fsops::OnConflict::Skip),
                        ] {
                            if ui.button(label).clicked() {
                                choice = Some(m);
                            }
                        }
                        cancel |= ui.button(tr!("Abbrechen", "Cancel")).clicked();
                        return;
                    }
                    let b = if danger {
                        egui::Button::new(RichText::new(ok_label).color(Color32::WHITE)).fill(pal().danger())
                    } else {
                        egui::Button::new(ok_label)
                    };
                    ok |= ui.add(b).clicked();
                    cancel |= ui.button(if save_arch { tr!("Nicht speichern", "Don't save") } else { tr!("Abbrechen", "Cancel") }).clicked();
                });
            });
        if let (Some(m), Some(Dialog { kind: DialogKind::Conflict(srcs, dir, cut, _), .. })) = (choice, &self.dialog) {
            let (srcs, dir, cut) = (srcs.clone(), dir.clone(), *cut);
            self.dialog = None;
            self.start_paste(srcs, dir, cut, m);
        } else if cancel {
            if let Some(Dialog { kind: DialogKind::SaveArchive(c, _, close), .. }) = self.dialog.take() {
                self.arch_discard.insert(c);
                if close {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        } else if ok {
            if let Some(d) = self.dialog.take() {
                self.finish_dialog(d);
            }
        }
    }

    fn finish_dialog(&mut self, d: Dialog) {
        let name = d.text.trim();
        match d.kind {
            DialogKind::Connect => {
                let ctx = self.ctx.clone();
                return self.apply(Act::Connect(name.to_string()), &ctx);
            }
            DialogKind::SaveArchive(c, a, close) => {
                if !close {
                    return self.spawn_op(tr!("Archiv schreiben", "Writing archive"), move || fsops::repack(&c, &a));
                }
                // vor dem Beenden: hier warten, ein Hintergrund-Thread stürbe mit dem Programm
                let r = fsops::repack(&c, &a);
                if r.msg.starts_with('⚠') {
                    self.status = r.msg;
                } else {
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                return;
            }
            DialogKind::Trash(p) => {
                self.sel.clear();
                return self.spawn_op(tr!("Papierkorb", "Trash"), move || fsops::trash(p));
            }
            DialogKind::Delete(p) => {
                self.sel.clear();
                return self.spawn_op(tr!("Löschen", "Deleting"), move || fsops::delete(p));
            }
            DialogKind::DeleteTag(t) => {
                self.tags.delete_tag(&t);
                if self.tag_filter.as_ref() == Some(&t) {
                    self.tag_filter = None;
                }
                self.save_tags();
                if self.place == Place::Tag(t) {
                    self.go(Place::Dir(dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))));
                }
                self.dirty = true;
                return;
            }
            DialogKind::NewTag(_) | DialogKind::RenameTag(_) if name.is_empty() => {
                self.status = tr!("⚠ Tag-Name fehlt", "⚠ Tag name missing").into();
                return;
            }
            DialogKind::NewTag(_) | DialogKind::RenameTag(_)
                if self.tags.defs.iter().any(|t| t.name == name) && !matches!(&d.kind, DialogKind::RenameTag(o) if o == name) =>
            {
                self.status = trf!("⚠ Tag „{name}“ gibt es schon", "⚠ Tag “{name}” already exists");
                return;
            }
            DialogKind::NewTag(paths) => {
                self.tags.define(name);
                for p in &paths {
                    self.tags.add(p, name.to_string());
                }
                self.save_tags();
                self.dirty = true;
                return;
            }
            DialogKind::RenameTag(old) => {
                self.tags.rename_tag(&old, name);
                if self.tag_filter.as_ref() == Some(&old) {
                    self.tag_filter = Some(name.to_string());
                }
                if self.place == Place::Tag(old) {
                    self.place = Place::Tag(name.to_string());
                }
                self.save_tags();
                self.dirty = true;
                return;
            }
            _ => {}
        }
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            self.status = tr!("⚠ Ungültiger Name", "⚠ Invalid name").into();
            return;
        }
        let r = match &d.kind {
            DialogKind::Rename(p) => {
                let to = p.with_file_name(name);
                if &to == p {
                    return;
                }
                if to.symlink_metadata().is_ok() {
                    self.status = trf!("⚠ „{name}“ existiert bereits", "⚠ “{name}” already exists");
                    return;
                }
                fs::rename(p, &to).map(|_| {
                    self.tags.rename(p, &to);
                    self.save_tags();
                    self.undo.push(fsops::Undo::Moved(vec![(p.clone(), to.clone())]));
                    to
                })
            }
            DialogKind::NewFolder(dir) => {
                let p = dir.join(name);
                fs::create_dir(&p).map(|_| {
                    self.undo.push(fsops::Undo::Created(vec![p.clone()]));
                    p
                })
            }
            _ => return,
        };
        match r {
            Ok(p) => {
                self.sel.clear();
                self.sel.insert(p);
                self.refresh();
            }
            Err(e) => self.status = format!("⚠ {e}"),
        }
    }

    fn props_window(&mut self, ctx: &egui::Context) {
        let Some(pr) = &mut self.props else { return };
        let mut open = true;
        let mut status = None;
        let mut hash_req = false;
        let name = pr.path.file_name().map_or(pr.path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        egui::Window::new(trf!("Eigenschaften von {name}", "Properties of {name}")).id(egui::Id::unique("props")).open(&mut open).default_width(420.0).show(ctx, |ui| {
            let meta = fs::metadata(&pr.path).ok();
            egui::Grid::new("props-grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                let mut line = |k: &str, v: String| {
                    ui.label(RichText::new(k).color(pal().dim));
                    ui.add(egui::Label::new(v).wrap());
                    ui.end_row();
                };
                line(tr!("Ort", "Location"), pr.path.parent().map_or(String::new(), |p| p.to_string_lossy().into_owned()));
                if let Some(l) = &pr.link {
                    line(tr!("Verknüpfung auf", "Link to"), l.to_string_lossy().into_owned());
                }
                let size = match (&pr.usage, pr.is_dir) {
                    (Some((t, f, _)), true) => format!("{} ({f} Dateien)", fmt_size(*t)),
                    (None, true) => tr!("wird berechnet …", "calculating …").into(),
                    _ => fmt_size(meta.as_ref().map_or(0, |m| m.len())),
                };
                line(tr!("Größe", "Size"), size);
                line(tr!("Geändert", "Modified"), fmt_time(meta.as_ref().and_then(|m| m.modified().ok())));
                line(tr!("Besitzer", "Owner"), pr.owner.clone());
            });
            ui.add_space(6.0);
            ui.label(RichText::new(tr!("Rechte", "Permissions")).strong());
            let mut mode = pr.mode;
            egui::Grid::new("perm").num_columns(4).show(ui, |ui| {
                ui.label("");
                for h in [tr!("Lesen", "Read"), tr!("Schreiben", "Write"), tr!("Ausführen", "Execute")] {
                    ui.label(RichText::new(h).color(pal().dim));
                }
                ui.end_row();
                for (row, who) in [tr!("Besitzer", "Owner"), tr!("Gruppe", "Group"), tr!("Andere", "Others")].iter().enumerate() {
                    ui.label(*who);
                    for col in 0..3 {
                        let bit = 0o400 >> (row * 3 + col);
                        let mut on = mode & bit != 0;
                        if ui.checkbox(&mut on, "").changed() {
                            mode ^= bit;
                        }
                    }
                    ui.end_row();
                }
            });
            if mode != pr.mode {
                use std::os::unix::fs::PermissionsExt;
                match fs::set_permissions(&pr.path, fs::Permissions::from_mode(mode & 0o7777)) {
                    Ok(()) => pr.mode = mode,
                    Err(e) => status = Some(format!("⚠ Rechte: {e}")),
                }
            }
            if pr.is_dir {
                if let Some((total, _, parts)) = &pr.usage {
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr!("Speicherbelegung", "Disk usage")).strong());
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for (n, sz) in parts.iter().take(30) {
                            let f = if *total > 0 { *sz as f32 / *total as f32 } else { 0.0 };
                            ui.horizontal(|ui| {
                                ui.add(egui::ProgressBar::new(f).desired_width(120.0).text(fmt_size(*sz)));
                                ui.label(n);
                            });
                        }
                    });
                }
            } else {
                ui.add_space(6.0);
                ui.label(RichText::new("SHA-256").strong());
                match &pr.hash {
                    Some(Ok(h)) => {
                        ui.add(egui::Label::new(RichText::new(h).monospace().size(T_SMALL)).wrap().selectable(true));
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut pr.compare).hint_text(tr!("Vergleichen mit …", "Compare with …")).desired_width(300.0));
                            let c = pr.compare.trim().to_lowercase();
                            if !c.is_empty() {
                                if c == *h {
                                    ui.label(RichText::new(ic(icons::CHECK_CIRCLE, tr!("gleich", "match"))).color(pal().success()));
                                } else {
                                    ui.label(RichText::new(ic(icons::X_CIRCLE, tr!("verschieden", "differ"))).color(pal().danger()));
                                }
                            }
                        });
                    }
                    Some(Err(e)) => {
                        ui.label(format!("⚠ {e}"));
                    }
                    None if pr.hashing => {
                        ui.spinner();
                    }
                    None => hash_req = ui.button(tr!("Berechnen", "Calculate")).clicked(),
                }
            }
        });
        if hash_req {
            pr.hashing = true;
            let (tx, ctx, p) = (self.tx.clone(), self.ctx.clone(), pr.path.clone());
            thread::spawn(move || {
                let r = fsops::sha256(&p);
                let _ = tx.send(Msg::Hash(p, r));
                ctx.request_repaint();
            });
        }
        if let Some(s) = status {
            self.status = s;
        }
        if !open {
            self.props = None;
        }
    }

    fn bulk_window(&mut self, ctx: &egui::Context) {
        let Some(b) = &mut self.bulk else { return };
        let mut open = true;
        let mut go = false;
        let width = (b.start + b.paths.len()).to_string().len();
        let pairs: Vec<(PathBuf, PathBuf)> = b
            .paths
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let old = p.file_name().unwrap_or_default().to_string_lossy();
                (p.clone(), p.with_file_name(fsops::bulk_name(&old, &b.find, &b.replace, &b.pattern, b.start + i, width)))
            })
            .collect();
        // Konflikte: doppelt im Ergebnis, ungültig, oder es gibt die Datei schon (und sie wird nicht selbst umbenannt)
        let mut seen = HashSet::new();
        let bad: Vec<bool> = pairs
            .iter()
            .map(|(_, n)| {
                let name = n.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                !seen.insert(n.clone())
                    || name.is_empty()
                    || name.contains('/')
                    || (n.symlink_metadata().is_ok() && !b.paths.contains(n))
            })
            .collect();
        let n_bad = bad.iter().filter(|x| **x).count();
        egui::Window::new(trf!("{} Elemente umbenennen", "Rename {} items", b.paths.len())).open(&mut open).default_width(560.0).show(ctx, |ui| {
            egui::Grid::new("bulk").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label(tr!("Suchen", "Find"));
                ui.text_edit_singleline(&mut b.find);
                ui.end_row();
                ui.label(tr!("Ersetzen durch", "Replace with"));
                ui.text_edit_singleline(&mut b.replace);
                ui.end_row();
                ui.label(tr!("Muster", "Pattern"));
                ui.text_edit_singleline(&mut b.pattern);
                ui.end_row();
                ui.label(tr!("Zählen ab", "Count from"));
                ui.add(egui::DragValue::new(&mut b.start).range(0..=999_999));
                ui.end_row();
            });
            ui.label(RichText::new(tr!("{name} = bisheriger Name (ohne Endung), {n} = laufende Nummer; die Endung bleibt.", "{name} = old name (without extension), {n} = running number; the extension stays.")).small().color(pal().dim));
            ui.separator();
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                egui::Grid::new("bulk-prev").num_columns(3).striped(true).show(ui, |ui| {
                    for ((o, n), x) in pairs.iter().zip(&bad).take(500) {
                        ui.label(o.file_name().unwrap_or_default().to_string_lossy());
                        ui.label(RichText::new(icons::ARROW_RIGHT).color(pal().dim));
                        let t = RichText::new(n.file_name().unwrap_or_default().to_string_lossy());
                        ui.label(if *x { t.color(pal().danger()) } else { t });
                        ui.end_row();
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                go = ui.add_enabled(n_bad == 0, egui::Button::new(tr!("Umbenennen", "Rename"))).clicked();
                if n_bad > 0 {
                    ui.label(RichText::new(trf!("{n_bad} Namen sind doppelt, ungültig oder schon vergeben", "{n_bad} names are duplicate, invalid or already taken")).color(pal().danger()));
                }
            });
        });
        if go {
            let pairs: Vec<_> = pairs.into_iter().filter(|(a, b)| a != b).collect();
            self.bulk = None;
            self.sel.clear();
            self.spawn_op(tr!("Umbenennen", "Rename"), move || fsops::rename_all(pairs));
        } else if !open {
            self.bulk = None;
        }
    }

    fn dups_window(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(d) = &mut self.dups else { return };
        let mut open = true;
        let mut trash = false;
        egui::Window::new(tr!("Duplikate", "Duplicates")).open(&mut open).default_width(560.0).show(ctx, |ui| {
            let Some(groups) = &d.groups else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("Suche gleiche Dateien …", "Looking for identical files …"));
                });
                return;
            };
            if groups.is_empty() {
                ui.label(tr!("Keine Duplikate gefunden.", "No duplicates found."));
                return;
            }
            let size = |g: &Vec<PathBuf>| g[0].metadata().map_or(0, |m| m.len());
            let waste: u64 = groups.iter().map(|g| size(g) * (g.len() as u64 - 1)).sum();
            ui.label(trf!("{} Gruppen, {} doppelt belegt", "{} groups, {} wasted", groups.len(), fmt_size(waste)));
            ui.horizontal(|ui| {
                if ui.button(tr!("In jeder Gruppe alle außer der ersten markieren", "Mark all but the first in each group")).clicked() {
                    d.marked = groups.iter().flat_map(|g| g[1..].iter().cloned()).collect();
                }
                if ui.button(tr!("Markierung aufheben", "Clear marks")).clicked() {
                    d.marked.clear();
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for g in groups.iter().take(500) {
                    ui.label(RichText::new(format!("{} × {}", g.len(), fmt_size(size(g)))).strong());
                    for p in g {
                        ui.horizontal(|ui| {
                            let mut on = d.marked.contains(p);
                            if ui.checkbox(&mut on, "").changed() {
                                if on {
                                    d.marked.insert(p.clone());
                                } else {
                                    d.marked.remove(p);
                                }
                            }
                            if ui.link(p.to_string_lossy()).on_hover_text(tr!("Im Ordner anzeigen", "Show in folder")).clicked() {
                                if let Some(dir) = p.parent() {
                                    acts.push(Act::Go(Place::Dir(dir.to_path_buf())));
                                    acts.push(Act::Select(p.clone()));
                                }
                            }
                        });
                    }
                    ui.add_space(4.0);
                }
            });
            ui.separator();
            trash = ui.add_enabled(!d.marked.is_empty(), egui::Button::new(trf!("{} markierte in den Papierkorb", "Move {} marked to trash", d.marked.len()))).clicked();
        });
        if trash {
            let paths: Vec<PathBuf> = d.marked.drain().collect();
            if let Some(groups) = &mut d.groups {
                for g in groups.iter_mut() {
                    g.retain(|p| !paths.contains(p));
                }
                groups.retain(|g| g.len() > 1);
            }
            self.spawn_op(tr!("Papierkorb", "Trash"), move || fsops::trash(paths));
        } else if !open {
            self.dups = None;
        }
    }

    /// Was belegt den Platz? Ordner anklicken = hineinschauen, wie Filelight/Baobab als Liste
    fn usage_window(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(u) = &mut self.usage else { return };
        let mut open = true;
        let mut trash = None;
        egui::Window::new(tr!("Speicherbelegung", "Disk usage")).open(&mut open).default_width(560.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let up = u.dir.parent().map(Path::to_path_buf);
                if tool_button(ui, icons::ARROW_UP, false, up.is_some(), tr!("Übergeordneter Ordner", "Parent folder")).clicked() {
                    acts.extend(up.map(Act::Usage));
                }
                ui.add(egui::Label::new(RichText::new(u.dir.display().to_string()).strong()).truncate());
            });
            let Some(items) = &u.items else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("Größen werden berechnet …", "Calculating sizes …"));
                });
                return;
            };
            let total: u64 = items.iter().map(|i| i.1).sum();
            ui.label(RichText::new(trf!("{} in {} Einträgen", "{} in {} entries", fmt_size(total), items.len())).color(pal().dim));
            ui.separator();
            let max = items.first().map_or(1, |i| i.1.max(1));
            egui::ScrollArea::vertical().max_height(440.0).show(ui, |ui| {
                for (p, n, is_dir) in items.iter().take(300) {
                    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    let paint = ui.painter_at(rect);
                    if resp.hovered() {
                        paint.rect_filled(rect, R, tint(10));
                    }
                    // Balken relativ zum größten Eintrag, Anteil am Ganzen als Zahl
                    let bar = Rect::from_min_size(rect.left_top() + vec2(4.0, 25.0), vec2((rect.width() - 8.0) * (*n as f32 / max as f32), 3.0));
                    paint.rect_filled(bar, 1.5, pal().accent);
                    let y = rect.top() + 13.0;
                    let ico = if *is_dir { icons::FOLDER } else { icons::FILE };
                    paint.text(pos2(rect.left() + 14.0, y), Align2::CENTER_CENTER, ico, FontId::proportional(ICON), pal().dim);
                    let name = p.file_name().unwrap_or_default().to_string_lossy();
                    let f = FontId::proportional(T_BODY);
                    paint.text(pos2(rect.left() + 30.0, y), Align2::LEFT_CENTER, elide(&paint, &name, &f, rect.width() - 200.0), f, pal().text);
                    let pct = if total > 0 { *n as f64 * 100.0 / total as f64 } else { 0.0 };
                    let label = format!("{}   {pct:.0} %", fmt_size(*n));
                    paint.text(pos2(rect.right() - 36.0, y), Align2::RIGHT_CENTER, label, FontId::proportional(T_SMALL), pal().dim);
                    // Papierkorb-Knopf am Zeilenende
                    let tr = Rect::from_center_size(pos2(rect.right() - 16.0, y), vec2(24.0, 24.0));
                    let tresp = ui.interact(tr, ui.scope_id().with(("usage-trash", p)), Sense::click()).on_hover_text(tr!("In den Papierkorb", "Move to trash"));
                    let tcol = if tresp.hovered() { pal().danger() } else { pal().dim };
                    paint.text(tr.center(), Align2::CENTER_CENTER, icons::TRASH, FontId::proportional(ICON), tcol);
                    if tresp.clicked() {
                        trash = Some(p.clone());
                    } else if resp.clicked() && *is_dir {
                        acts.push(Act::Usage(p.clone()));
                    }
                    if resp.hovered() {
                        resp.on_hover_text(if *is_dir { tr!("Klicken: hineinschauen", "Click: look inside") } else { tr!("Datei", "File") });
                    }
                }
            });
            ui.separator();
            if ui.button(ic(icons::FOLDER_OPEN, tr!("Ordner öffnen", "Open folder"))).clicked() {
                acts.push(Act::Go(Place::Dir(u.dir.clone())));
            }
        });
        if let Some(p) = trash {
            if let Some(items) = &mut u.items {
                items.retain(|i| i.0 != p);
            }
            self.spawn_op(tr!("Papierkorb", "Trash"), move || fsops::trash(vec![p]));
        } else if !open {
            self.usage = None;
        }
    }

    /// die nicht aktive Hälfte: einfache Liste; Klick macht sie zur aktiven
    fn split_ui(&self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some(s) = &self.split else { return };
        let area = ui.max_rect();
        let bg = ui.interact(area, ui.scope_id().with("split-bg"), Sense::click());
        if bg.clicked() {
            acts.push(Act::FocusSplit);
        }
        ui.horizontal(|ui| {
            let up = self.split_dir().is_some_and(|d| d.parent().is_some());
            if tool_button(ui, icons::ARROW_UP, false, up, tr!("Übergeordneter Ordner", "Parent folder")).clicked() {
                acts.push(Act::SplitUp);
            }
            let title = match &s.tab.place {
                Place::Dir(d) => d.display().to_string(),
                p => place_title(p),
            };
            let r = ui.add(egui::Label::new(RichText::new(title).color(pal().dim)).truncate().sense(Sense::click()));
            if r.on_hover_text(tr!("Klicken: diese Hälfte aktivieren", "Click: make this side active")).clicked() {
                acts.push(Act::FocusSplit);
            }
        });
        ui.separator();
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let row_h = if self.cfg.compact { 24.0 } else { 28.0 };
        egui::ScrollArea::vertical().id_salt("split").auto_shrink([false; 2]).show_rows(ui, row_h, s.entries.len(), |ui, range| {
            for e in &s.entries[range] {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click_and_drag());
                if ui.is_rect_visible(rect) {
                    let p = ui.painter_at(rect);
                    if resp.hovered() {
                        p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), R, tint(10));
                    }
                    let (ic, col) = icon(e);
                    let y = rect.center().y;
                    p.text(pos2(rect.left() + 22.0, y), Align2::CENTER_CENTER, ic, fill_font(20.0), col);
                    if !e.is_dir {
                        p.text(pos2(rect.right() - 10.0, y), Align2::RIGHT_CENTER, fmt_size(e.size), FontId::proportional(T_SMALL), pal().dim);
                    }
                    let f = FontId::proportional(T_BODY);
                    let name = elide(&p, &e.name, &f, rect.width() - 120.0);
                    p.text(pos2(rect.left() + 36.0, y), Align2::LEFT_CENTER, name, f, pal().text);
                }
                if resp.dragged() {
                    resp.dnd_set_drag_payload(DragPaths(vec![e.path.clone()]));
                }
                if e.is_dir {
                    self.drop_target(ui, &resp, rect, &e.path, acts);
                }
                if resp.double_clicked() {
                    acts.push(if e.is_dir { Act::SplitGo(e.path.clone()) } else { Act::Open(e.path.clone(), false) });
                } else if resp.clicked() {
                    acts.push(Act::FocusSplit);
                    acts.push(Act::Select(e.path.clone()));
                }
            }
        });
        // Ablegen auf freie Fläche = in den Ordner dieser Hälfte
        if let Some(d) = self.split_dir() {
            if !acts.iter().any(|a| matches!(a, Act::Drop(..))) {
                self.drop_target(ui, &bg, area, &d, acts);
            }
        }
    }

    fn cmp_window(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        use fsops::Side;
        let Some(c) = &mut self.cmp else { return };
        let (mut open, mut run, mut again) = (true, None, false);
        egui::Window::new(tr!("Ordner vergleichen", "Compare folders")).open(&mut open).default_width(620.0).show(ctx, |ui| {
            ui.label(RichText::new(trf!("Links:   {}", "Left:   {}", c.a.display())).color(pal().dim));
            ui.label(RichText::new(trf!("Rechts: {}", "Right: {}", c.b.display())).color(pal().dim));
            ui.separator();
            let Some(diffs) = &c.diffs else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("Vergleiche …", "Comparing …"));
                });
                return;
            };
            if diffs.is_empty() {
                ui.label(tr!("Beide Ordner haben denselben Inhalt.", "Both folders have the same content."));
                return;
            }
            egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                for d in diffs {
                    let (txt, col) = match d.side {
                        Side::NurLinks => (ic(icons::ARROW_RIGHT, tr!("fehlt rechts", "missing on right")), pal().accent),
                        Side::NurRechts => (ic(icons::ARROW_LEFT, tr!("fehlt links", "missing on left")), pal().accent),
                        Side::LinksNeuer => (ic(icons::ARROW_RIGHT, tr!("links neuer", "newer on left")), pal().text),
                        Side::RechtsNeuer => (ic(icons::ARROW_LEFT, tr!("rechts neuer", "newer on right")), pal().text),
                        Side::Verschieden => (ic(icons::WARNING, tr!("Datei/Ordner", "file/folder")), pal().danger()),
                    };
                    ui.horizontal(|ui| {
                        let mut on = d.side != Side::Verschieden && !c.off.contains(&d.rel);
                        let r = ui.add_enabled(d.side != Side::Verschieden, egui::Checkbox::without_text(&mut on));
                        if r.changed() {
                            if on {
                                c.off.remove(&d.rel);
                            } else {
                                c.off.insert(d.rel.clone());
                            }
                        }
                        ui.add_sized(vec2(110.0, 18.0), egui::Label::new(RichText::new(txt).color(col)));
                        ui.label(format!("{}{}", d.rel.display(), if d.is_dir { "/" } else { "" }));
                    });
                }
            });
            ui.separator();
            ui.label(
                RichText::new(tr!("Fehlendes und Neueres wird auf die andere Seite kopiert. Gelöscht wird nichts; überschriebene Dateien kommen in den Papierkorb.", "Missing and newer items are copied to the other side. Nothing is deleted; overwritten files go to the trash."))
                    .small()
                    .color(pal().dim),
            );
            let pairs: Vec<(PathBuf, PathBuf)> = diffs
                .iter()
                .filter(|d| d.side != Side::Verschieden && !c.off.contains(&d.rel))
                .map(|d| match d.side {
                    Side::NurLinks | Side::LinksNeuer => (c.a.join(&d.rel), c.b.join(&d.rel)),
                    _ => (c.b.join(&d.rel), c.a.join(&d.rel)),
                })
                .collect();
            ui.horizontal(|ui| {
                if ui.add_enabled(!pairs.is_empty(), egui::Button::new(ic(icons::ARROWS_LEFT_RIGHT, &format!("{} abgleichen", pairs.len())))).clicked() {
                    run = Some(pairs);
                }
                if ui.button(ic(icons::ARROWS_CLOCKWISE, tr!("Neu vergleichen", "Compare again"))).clicked() {
                    again = true;
                }
            });
        });
        if !open || run.is_some() {
            self.cmp = None;
        }
        if again {
            acts.push(Act::Compare);
        }
        if let Some(pairs) = run {
            let pr = Arc::new(fsops::Progress::default());
            self.ops.push(pr.clone());
            self.spawn_op(tr!("Abgleichen", "Syncing"), move || fsops::sync(pairs, &pr));
        }
    }

    fn rules_window(&mut self, ctx: &egui::Context) {
        if !self.show_rules {
            return;
        }
        let mut open = true;
        let (mut changed, mut run) = (false, false);
        let cur = self.cur_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        egui::Window::new(tr!("Automatisierungen", "Automations")).open(&mut open).default_width(580.0).show(ctx, |ui| {
            ui.label(RichText::new(tr!("Regeln sortieren Dateien aus einem Quellordner automatisch ein. Laufende Downloads (.part, .crdownload) und Dateien jünger als 5 s werden übersprungen.", "Rules sort files from a source folder automatically. Running downloads (.part, .crdownload) and files younger than 5 s are skipped.")).color(pal().dim));
            changed |= ui.checkbox(&mut self.cfg.auto_rules, tr!("Automatisch alle 10 Sekunden ausführen", "Run automatically every 10 seconds")).changed();
            ui.add_space(4.0);
            let mut del = None;
            egui::ScrollArea::vertical().max_height(440.0).show(ui, |ui| {
                for (i, r) in self.cfg.rules.iter_mut().enumerate() {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            changed |= ui.checkbox(&mut r.enabled, "").on_hover_text(tr!("Aktiv", "Active")).changed();
                            changed |= ui.add(egui::TextEdit::singleline(&mut r.name).desired_width(360.0)).changed();
                            if tool_button(ui, icons::TRASH, false, true, tr!("Regel löschen", "Delete rule")).clicked() {
                                del = Some(i);
                            }
                        });
                        egui::Grid::new(("rule", i)).num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                            let dir_field = |ui: &mut Ui, label: &str, val: &mut String| {
                                ui.label(label);
                                let mut c = false;
                                ui.horizontal(|ui| {
                                    c = ui.add(egui::TextEdit::singleline(val).desired_width(330.0)).changed();
                                    if ui.small_button(tr!("Aktueller Ordner", "Current folder")).clicked() && !cur.is_empty() {
                                        *val = cur.clone();
                                        c = true;
                                    }
                                });
                                ui.end_row();
                                c
                            };
                            changed |= dir_field(ui, tr!("Quellordner", "Source folder"), &mut r.source);
                            ui.label(tr!("Dateiendungen", "File extensions"));
                            changed |= ui.add(egui::TextEdit::singleline(&mut r.extensions).hint_text(tr!("pdf, jpg  (leer = alle)", "pdf, jpg  (empty = all)"))).changed();
                            ui.end_row();
                            ui.label(tr!("Name enthält", "Name contains"));
                            changed |= ui.add(egui::TextEdit::singleline(&mut r.name_contains).hint_text("optional, z.B. Rechnung")).changed();
                            ui.end_row();
                            ui.label(tr!("Aktion", "Action"));
                            egui::ComboBox::from_id_salt(("act", i)).selected_text(r.action.label()).show_ui(ui, |ui| {
                                for a in Action::ALL {
                                    changed |= ui.selectable_value(&mut r.action, a, a.label()).changed();
                                }
                            });
                            ui.end_row();
                            if r.action == Action::Markieren {
                                ui.label(tr!("Tag", "Tag"));
                                egui::ComboBox::from_id_salt(("tag", i)).selected_text(&r.tag).show_ui(ui, |ui| {
                                    for d in &self.tags.defs {
                                        changed |= ui.selectable_value(&mut r.tag, d.name.clone(), &d.name).changed();
                                    }
                                });
                                ui.end_row();
                            } else {
                                changed |= dir_field(ui, tr!("Zielordner", "Target folder"), &mut r.target);
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
            });
            if let Some(i) = del {
                self.cfg.rules.remove(i);
                changed = true;
            }
            ui.horizontal(|ui| {
                if ui.button(ic(icons::PLUS, tr!("Neue Regel", "New rule"))).clicked() {
                    self.cfg.rules.push(store::Rule { source: cur.clone(), ..Default::default() });
                    changed = true;
                }
                if ui.button(ic(icons::PLAY, tr!("Jetzt ausführen", "Run now"))).clicked() {
                    run = true;
                }
            });
        });
        self.show_rules = open;
        if changed {
            self.save_cfg();
        }
        if run {
            self.run_rules(true);
        }
    }
}

fn git_color(code: &str) -> Color32 {
    match code {
        "?" | "A" => pal().success(),
        "D" => pal().danger(),
        _ => pal().warning(),
    }
}

/// Ordner zuerst, dann nach Name (zweite Hälfte der geteilten Ansicht)
fn sort_simple(v: &mut [Entry]) {
    v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.lname.cmp(&b.lname)));
}

/// Symbolknopf der Werkzeugleiste; `on` = eingeschaltet
/// Minimieren, Maximieren, Schließen wie in der KDE-Titelleiste (von rechts nach links)
fn window_buttons(ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let close = egui::Button::new(RichText::new(icons::X).size(ICON)).min_size(BTN).frame_when_inactive(false);
    let close = ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets.hovered;
        (w.weak_bg_fill, w.fg_stroke.color) = (pal().danger(), Color32::WHITE);
        ui.add(close).on_hover_text(tr!("Schließen", "Close"))
    });
    if close.inner.clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    let (icon, tip) = if max { (icons::CORNERS_IN, tr!("Wiederherstellen", "Restore")) } else { (icons::CARET_UP, tr!("Maximieren", "Maximize")) };
    if tool_button(ui, icon, false, true, tip).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
    }
    if tool_button(ui, icons::CARET_DOWN, false, true, tr!("Minimieren", "Minimize")).clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }
}

/// Programmlogo für die Titelleiste, einmal geladen und in egui zwischengespeichert
fn logo(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("logo");
    if let Some(t) = ctx.data(|d| d.get_temp(id)) {
        return t;
    }
    let png = eframe::icon_data::from_png_bytes(include_bytes!("../assets/patina-logo/png/patina-48.png")).expect("eingebettetes Logo");
    let img = egui::ColorImage::from_rgba_unmultiplied([png.width as usize, png.height as usize], &png.rgba);
    let t = ctx.load_texture("logo", img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

/// Fensterecken rund, außer maximiert oder im Vollbild
fn win_round(ctx: &egui::Context) -> bool {
    !ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false))
}

/// Ohne Systemrahmen: Ränder zum Größeziehen und eine feine Kontur ums Fenster
fn window_frame(ui: &mut Ui) {
    use egui::{CursorIcon as C, ResizeDirection as D};
    let ctx = ui.ctx().clone();
    if !win_round(&ctx) {
        return;
    }
    let r = ctx.content_rect();
    ui.painter().rect_stroke(r, R_LARGE, Stroke::new(1.0, pal().line), egui::StrokeKind::Inside);
    let (e, c) = (5.0, 14.0); // Randbreite, Eckgröße
    // Ecken zuletzt: in egui gewinnt das zuletzt angemeldete Feld
    let zones = [
        (egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + e)), D::North, C::ResizeNorth),
        (egui::Rect::from_min_max(egui::pos2(r.min.x, r.max.y - e), r.max), D::South, C::ResizeSouth),
        (egui::Rect::from_min_max(r.min, egui::pos2(r.min.x + e, r.max.y)), D::West, C::ResizeWest),
        (egui::Rect::from_min_max(egui::pos2(r.max.x - e, r.min.y), r.max), D::East, C::ResizeEast),
        (egui::Rect::from_min_max(r.min, r.min + vec2(c, c)), D::NorthWest, C::ResizeNorthWest),
        (egui::Rect::from_min_max(egui::pos2(r.max.x - c, r.min.y), egui::pos2(r.max.x, r.min.y + c)), D::NorthEast, C::ResizeNorthEast),
        (egui::Rect::from_min_max(egui::pos2(r.min.x, r.max.y - c), egui::pos2(r.min.x + c, r.max.y)), D::SouthWest, C::ResizeSouthWest),
        (egui::Rect::from_min_max(r.max - vec2(c, c), r.max), D::SouthEast, C::ResizeSouthEast),
    ];
    for (i, (rect, dir, cursor)) in zones.into_iter().enumerate() {
        let resp = ui.interact(rect, egui::Id::unique(("resize", i)), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ctx.set_cursor_icon(cursor);
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

fn tool_button(ui: &mut Ui, icon: &str, on: bool, enabled: bool, tip: &str) -> Response {
    let b = egui::Button::new(RichText::new(icon).size(ICON)).min_size(BTN).frame_when_inactive(on).selected(on);
    ui.add_enabled(enabled, b).on_hover_text(tip)
}

/// Auswahl aus mehreren (Optionsfeld); true = angeklickt
fn choice_item(ui: &mut Ui, on: bool, icon: &str, label: &str) -> bool {
    let mark = if on { icons::RADIO_BUTTON } else { icons::CIRCLE };
    let text = if icon.is_empty() { label.to_string() } else { ic(icon, label) };
    let clicked = ui.add(egui::Button::new(ic(mark, &text))).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// Ein/Aus-Eintrag mit Häkchenfeld und Tastenkürzel
fn check_item(ui: &mut Ui, acts: &mut Vec<Act>, on: bool, label: &str, key: &str, a: Act) {
    menu_item(ui, acts, if on { icons::CHECK_SQUARE } else { icons::SQUARE }, label, key, a);
}

/// Menüeintrag: Symbol, Text, Tastenkürzel rechtsbündig
fn menu_item(ui: &mut Ui, acts: &mut Vec<Act>, icon: &str, label: &str, key: &str, a: Act) {
    let b = egui::Button::new(ic(icon, label)).shortcut_text(RichText::new(key).color(pal().dim));
    if ui.add(b).clicked() {
        acts.push(a);
        ui.close();
    }
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).size(T_SMALL).color(pal().dim));
    ui.add_space(2.0);
}

fn side_item(ui: &mut Ui, on: bool, icon: &str, icol: Color32, text: &str, badge: Option<usize>) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let p = ui.painter();
    let bg = if on {
        pal().accent.gamma_multiply(0.3)
    } else if resp.hovered() {
        tint(10)
    } else {
        Color32::TRANSPARENT
    };
    p.rect_filled(rect, R, bg);
    let y = rect.center().y;
    if icon == icons::CIRCLE {
        p.circle_filled(pos2(rect.left() + 18.0, y), 5.0, icol); // Tag-Farbe
    } else {
        p.text(pos2(rect.left() + 18.0, y), Align2::CENTER_CENTER, icon, FontId::proportional(ICON), icol);
    }
    p.text(pos2(rect.left() + 34.0, y), Align2::LEFT_CENTER, text, FontId::proportional(T_BODY), pal().text);
    if let Some(n) = badge {
        p.text(pos2(rect.right() - 10.0, y), Align2::RIGHT_CENTER, n.to_string(), FontId::proportional(T_SMALL), pal().dim);
    }
    resp
}

fn dot_button(ui: &mut Ui, color: Color32, on: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    let c = rect.center();
    ui.painter().circle_filled(c, if resp.hovered() { 7.5 } else { 6.5 }, color);
    if on {
        ui.painter().circle_stroke(c, 9.0, Stroke::new(1.5, pal().text));
    }
    resp
}

/// Bildgröße seitenverhältnistreu in einen Bereich einpassen
fn fit(size: Vec2, area: Rect) -> Rect {
    let s = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * s)
}

fn elide(p: &egui::Painter, s: &str, f: &FontId, max: f32) -> String {
    let w = |s: String| p.layout_no_wrap(s, f.clone(), pal().text).size().x;
    if w(s.to_string()) <= max {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if w(chars[..mid].iter().collect::<String>() + "…") <= max {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

impl eframe::App for App {
    /// Textfelder brauchen Copy/Cut/Paste-Ereignisse; ohne clipboard_shortcuts kommen nur Tasten an.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if !ctx.egui_wants_keyboard_input() {
            return;
        }
        for e in &mut raw.events {
            let new = match e {
                Event::Key { key: Key::C, pressed: true, modifiers, .. } if modifiers.command => Event::Copy,
                Event::Key { key: Key::X, pressed: true, modifiers, .. } if modifiers.command => Event::Cut,
                Event::Key { key: Key::V, pressed: true, modifiers, .. } if modifiers.command => {
                    match self.sysclip().and_then(|c| c.get_text().ok()) {
                        Some(t) => Event::Paste(t.replace("\r\n", "\n")),
                        None => continue,
                    }
                }
                _ => continue,
            };
            *e = new;
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4] // durchsichtig, damit die runden Ecken freibleiben
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        self.sync_zoom(ctx);
        self.poll(ctx);
        self.ops.retain(|p| Arc::strong_count(p) > 1); // der Kopier-Thread hält die zweite Referenz
        self.thumbs.borrow_mut().poll(ctx);
        let title = format!("{} – Patina", place_title(&self.place));
        if title != self.win_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.win_title = title;
        }
        let mut acts = Vec::new();
        // Dateien aus anderen Programmen → in den aktuellen Ordner kopieren
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if let (false, Some(d)) = (dropped.is_empty(), self.cur_dir()) {
            acts.push(Act::Drop(dropped, d, true));
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.dialog.is_none() {
            let changed = self.archives.iter().find(|(c, a)| !self.arch_discard.contains(*c) && fsops::archive_changed(c, a));
            if let Some((c, a)) = changed.map(|(c, a)| (c.clone(), a.clone())) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.dialog = Some(Dialog { kind: DialogKind::SaveArchive(c, a, true), text: String::new(), focus: false });
            }
        }
        self.keys(ctx, &mut acts);
        if self.dirty {
            self.rebuild();
        }
        self.want_preview();
        if !egui::Popup::is_any_open(ctx) {
            self.open_with.borrow_mut().clear(); // beim nächsten Aufklappen neu nachsehen
        }
        let bar = |c: Color32| egui::Frame::new().fill(c).inner_margin(egui::Margin::symmetric(10, 6));
        // Ober- und Unterleiste reichen bis in die Fensterecken und tragen deren Rundung
        let r = if win_round(ctx) { R_LARGE.nw } else { 0 };
        let top = bar(pal().bar).corner_radius(CornerRadius { nw: r, ne: r, sw: 0, se: 0 });
        let bottom = bar(pal().side).corner_radius(CornerRadius { nw: 0, ne: 0, sw: r, se: r });
        egui::Panel::top("top").frame(top).show(ui, |ui| self.top(ui, &mut acts));
        egui::Panel::bottom("status").frame(bottom).show(ui, |ui| self.status_bar(ui));
        if self.filter.is_some() {
            // Namensfilter unten über der Statusleiste, wie Dolphins Filterleiste
            egui::Panel::bottom("filterbar").frame(bar(pal().bar)).show(ui, |ui| self.filter_bar(ui, &mut acts));
        }
        egui::Panel::left("side")
            .resizable(true)
            .default_size(210.0)
            .frame(bar(pal().side))
            .show(ui, |ui| self.sidebar(ui, &mut acts));
        if self.cfg.preview {
            egui::Panel::right("preview")
                .resizable(true)
                .default_size(300.0)
                .frame(bar(pal().side))
                .show(ui, |ui| self.preview_ui(ui, false));
        }
        if let Some(left) = self.split.as_ref().map(|s| s.left) {
            // feste halbe Breite: beim Wechsel der aktiven Hälfte springt nichts
            let w = ui.available_width() / 2.0;
            let panel = if left { egui::Panel::left("split") } else { egui::Panel::right("split") };
            panel
                .exact_size(w)
                .frame(egui::Frame::new().fill(pal().side).inner_margin(egui::Margin::symmetric(6, 4)))
                .show(ui, |ui| self.split_ui(ui, &mut acts));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal().bg).inner_margin(egui::Margin::symmetric(6, 4)))
            .show(ui, |ui| self.central(ui, &mut acts));
        window_frame(ui); // nach den Leisten, damit die Ränder Vorrang haben
        if self.quick {
            let size = ctx.content_rect().size() * 0.85;
            let r = egui::Modal::new(egui::Id::unique("quick")).show(ctx, |ui| {
                ui.set_min_size(size);
                ui.set_max_size(size);
                self.preview_ui(ui, true);
            });
            if r.backdrop_response.clicked() {
                self.quick = false;
            }
        }
        self.scroll_to = None;
        self.drag_out(ctx);
        self.drag_overlay(ctx);
        self.dialog_ui(ctx);
        self.props_window(ctx);
        self.bulk_window(ctx);
        self.dups_window(ctx, &mut acts);
        self.usage_window(ctx, &mut acts);
        self.cmp_window(ctx, &mut acts);
        self.rules_window(ctx);
        self.settings_window(ctx);
        for a in acts {
            self.apply(a, ctx);
        }
        if self.dirty {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_and_size_format() {
        let _g = i18n::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        i18n::set("de");
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000); // 14.11.2023 22:13 UTC
        let s = fmt_time(Some(t));
        assert!(s.starts_with("14.11.2023 ") || s.starts_with("15.11.2023 "), "{s}");
        assert_eq!(s.len(), 16);
        assert_eq!(fmt_time(None), "");
        assert_eq!(fmt_size(1536), "1,5 KB");
        assert_eq!(fmt_size(3 << 40), "3,0 TB");
        assert_eq!(mode_str(0o100754), "rwxr-xr--");
    }
}
