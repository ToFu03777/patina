//! Deutsch/Englisch. Jeder sichtbare Text steht mit beiden Fassungen an Ort und Stelle:
//! `tr!("Kopieren", "Copy")`, mit Werten `trf!("{n} Dateien", "{n} files")` (wie `format!`).
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static EN: AtomicBool = AtomicBool::new(false);

pub fn en() -> bool {
    EN.load(Relaxed)
}

/// Sprache setzen: "de", "en" oder leer = Systemsprache (LC_ALL, LC_MESSAGES, LANG; sonst Englisch)
pub fn set(lang: &str) {
    let sys = || {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|v| std::env::var(v).ok())
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    };
    let l = if lang.is_empty() { sys() } else { lang.to_string() };
    EN.store(!l.starts_with("de"), Relaxed);
}

#[macro_export]
macro_rules! tr {
    ($de:literal, $en:literal) => {
        if $crate::i18n::en() {
            $en
        } else {
            $de
        }
    };
}

#[macro_export]
macro_rules! trf {
    ($de:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if $crate::i18n::en() {
            format!($en $(, $a)*)
        } else {
            format!($de $(, $a)*)
        }
    };
}

/// Tests, die die Sprache umstellen, laufen nacheinander
#[cfg(test)]
pub static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    #[test]
    fn switches_language() {
        let _g = super::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let n = 3;
        super::set("en");
        assert_eq!(trf!("{n} Dateien", "{n} files"), "3 files");
        assert_eq!(tr!("Kopieren", "Copy"), "Copy");
        super::set("de_DE.UTF-8");
        assert_eq!(trf!("{} Dateien", "{} files", n), "3 Dateien");
    }
}
