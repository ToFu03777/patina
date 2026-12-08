//! Laufwerke (lsblk/udisksctl), Netzwerk-Freigaben (/proc/mounts, kio-fuse) und Server im Netz (avahi).
//! Alles hier kann blockieren (hängende Netzlaufwerke, langsame Tools) → nur aus Hintergrund-Threads aufrufen.
use crate::fsops::run_output;
use serde::Deserialize;
use std::{
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    pub icon: &'static str,
    /// Einhängepunkt; None = nicht eingehängt
    pub mount: Option<PathBuf>,
    /// Blockgerät für udisksctl (nur lokale Laufwerke)
    pub dev: Option<String>,
    /// (gesamt, frei) in Bytes
    pub space: Option<(u64, u64)>,
    pub removable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub url: String,
}

/// (gesamt, für Nutzer frei) in Bytes
pub fn space(p: &Path) -> Option<(u64, u64)> {
    let c = CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c ist ein gültiger C-String, s ein ausreichend großer, beschreibbarer Puffer
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let f = s.f_frsize as u64;
    Some((s.f_blocks as u64 * f, s.f_bavail as u64 * f))
}

/// statvfs mit Zeitlimit: ein hängendes Netzlaufwerk darf den Geräte-Scan nicht blockieren.
/// Der hängende Aufruf läuft in seinem Thread weiter; solange er hängt, wird derselbe Pfad nicht erneut gefragt.
fn space_timeout(p: &Path) -> Option<(u64, u64)> {
    static HUNG: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    let hung = || HUNG.lock().unwrap_or_else(|e| e.into_inner());
    if hung().iter().any(|h| h == p) {
        return None;
    }
    hung().push(p.to_path_buf());
    let (tx, rx) = std::sync::mpsc::channel();
    let path = p.to_path_buf();
    std::thread::spawn(move || {
        let r = space(&path);
        hung().retain(|h| h != &path);
        let _ = tx.send(r);
    });
    rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten()
}

#[derive(Deserialize)]
struct Lsblk {
    blockdevices: Vec<Blk>,
}

#[derive(Deserialize)]
struct Blk {
    path: String,
    label: Option<String>,
    #[serde(default)]
    mountpoints: Vec<Option<String>>,
    size: Option<u64>,
    fstype: Option<String>,
    #[serde(default)]
    hotplug: bool,
    #[serde(default)]
    rm: bool,
}

const HIDDEN_MOUNTS: [&str; 4] = ["/boot", "/efi", "/boot/efi", "[SWAP]"];
const SKIP_FS: [&str; 5] = ["swap", "crypto_LUKS", "LVM2_member", "linux_raid_member", "squashfs"];

/// Lokale Laufwerke mit Dateisystem (eingehängt oder nicht)
pub fn drives() -> Vec<Device> {
    let Ok(out) = run_output(
        Command::new("lsblk").args(["-J", "-b", "-l", "-o", "PATH,LABEL,MOUNTPOINTS,SIZE,FSTYPE,HOTPLUG,RM"]),
        5,
    ) else {
        return vec![];
    };
    let Ok(l) = serde_json::from_str::<Lsblk>(&out) else { return vec![] };
    let mut v: Vec<Device> = l
        .blockdevices
        .into_iter()
        .filter(|b| b.fstype.as_deref().is_some_and(|f| !SKIP_FS.contains(&f)) && !b.path.starts_with("/dev/zram"))
        .filter_map(|b| {
            let mounts: Vec<String> = b.mountpoints.into_iter().flatten().collect();
            if mounts.iter().any(|m| HIDDEN_MOUNTS.contains(&m.as_str())) {
                return None;
            }
            // Btrfs-Subvolumes: "/" bevorzugen, sonst der kürzeste Pfad
            let mount = mounts.iter().find(|m| *m == "/").or_else(|| mounts.iter().min_by_key(|m| m.len())).map(PathBuf::from);
            let removable = b.hotplug || b.rm;
            let name = if mount.as_deref() == Some(Path::new("/")) {
                "System".to_string()
            } else if let Some(l) = b.label.filter(|l| !l.is_empty()) {
                l
            } else if let Some(m) = mount.as_ref().and_then(|m| m.file_name()) {
                m.to_string_lossy().into_owned()
            } else {
                trf!("{} Laufwerk", "{} drive", crate::fmt_size(b.size.unwrap_or(0)))
            };
            let space = mount.as_deref().and_then(space_timeout);
            Some(Device { name, icon: if removable { crate::icons::USB } else { crate::icons::HARD_DRIVE }, mount, dev: Some(b.path), space, removable })
        })
        .collect();
    v.sort_by_key(|d| (d.mount.as_deref() != Some(Path::new("/")), d.mount.is_none(), d.name.to_lowercase()));
    v
}

const NET_FS: [&str; 9] = ["cifs", "smb3", "nfs", "nfs4", "fuse.sshfs", "sshfs", "davfs", "fuse.rclone", "fuse.kio-fuse"];

/// Eingehängte Netzwerk-Freigaben
pub fn network_mounts() -> Vec<Device> {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut v = vec![];
    for line in mounts.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        let [src, mnt, fs, ..] = f.as_slice() else { continue };
        if !NET_FS.contains(fs) {
            continue;
        }
        let mnt = PathBuf::from(unescape_mount(mnt));
        if *fs == "fuse.kio-fuse" {
            // kio-fuse hängt alles unter einem Punkt ein: <mnt>/<protokoll>/<server>/
            for proto in std::fs::read_dir(&mnt).into_iter().flatten().flatten() {
                for host in std::fs::read_dir(proto.path()).into_iter().flatten().flatten() {
                    let name = format!("{} ({})", host.file_name().to_string_lossy(), proto.file_name().to_string_lossy());
                    v.push(Device { name, icon: crate::icons::GLOBE, mount: Some(host.path()), dev: None, space: None, removable: false });
                }
            }
            continue;
        }
        let space = space_timeout(&mnt);
        let name = src.trim_start_matches("//").to_string();
        v.push(Device { name, icon: crate::icons::GLOBE, mount: Some(mnt), dev: None, space, removable: false });
    }
    v
}

/// /proc/mounts kodiert Leerzeichen usw. als \040
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Server im lokalen Netz (Zeroconf). Dauert ~1–3 s.
pub fn discover() -> Vec<Server> {
    let Ok(out) = run_output(Command::new("avahi-browse").args(["-a", "-r", "-p", "-t", "-k"]), 8) else {
        return vec![];
    };
    let mut v: Vec<Server> = vec![];
    for line in out.lines() {
        // =;iface;proto;name;type;domain;host;addr;port;txt
        let f: Vec<&str> = line.split(';').collect();
        if f.len() < 9 || f[0] != "=" {
            continue;
        }
        let scheme = match f[4] {
            "_smb._tcp" => "smb",
            "_sftp-ssh._tcp" => "sftp",
            "_ftp._tcp" => "ftp",
            "_webdav._tcp" => "webdav",
            "_webdavs._tcp" => "webdavs",
            "_nfs._tcp" => "nfs",
            _ => continue,
        };
        let host = f[6].trim_end_matches('.');
        if host.is_empty() || host.contains(['/', '@', ' ']) {
            continue;
        }
        let url = format!("{scheme}://{host}/");
        if !v.iter().any(|s| s.url == url) {
            v.push(Server { name: format!("{host} ({scheme})"), url });
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// Laufwerk einhängen; liefert den Einhängepunkt. Polkit fragt bei Bedarf selbst nach dem Passwort.
pub fn mount(dev: &str) -> Result<PathBuf, String> {
    let out = run_output(Command::new("udisksctl").args(["mount", "-b", dev]), 120)?;
    // "Mounted /dev/sdc1 at /run/media/user/STICK"
    out.split(" at ").nth(1).map(|p| PathBuf::from(p.trim().trim_end_matches('.'))).ok_or(out)
}

pub fn unmount(dev: &str) -> Result<(), String> {
    run_output(Command::new("udisksctl").args(["unmount", "-b", dev]), 60).map(|_| ())
}

/// Netzwerk-Adresse über KDEs kio-fuse als Ordner bereitstellen (Passwortabfrage macht KDE).
pub fn mount_url(url: &str) -> Result<PathBuf, String> {
    let ok = ["smb://", "sftp://", "ftp://", "webdav://", "webdavs://", "nfs://", "fish://"].iter().any(|s| url.starts_with(s));
    if !ok || url.chars().any(char::is_control) {
        return Err(tr!("Adresse muss mit smb://, sftp://, ftp://, webdav:// oder nfs:// beginnen", "Address must start with smb://, sftp://, ftp://, webdav:// or nfs://").into());
    }
    let out = run_output(
        Command::new("busctl").args(["--user", "--timeout=180", "call", "org.kde.KIOFuse", "/org/kde/KIOFuse", "org.kde.KIOFuse.VFS", "mountUrl", "s", url]),
        190,
    )?;
    // Antwort: s "/run/user/1000/kio-fuse-XXXX/smb/server/freigabe"
    let p = out.trim().strip_prefix("s ").map(|s| s.trim_matches('"')).unwrap_or("");
    if p.is_empty() {
        return Err(format!("kio-fuse: {}", out.trim()));
    }
    Ok(PathBuf::from(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape() {
        assert_eq!(unescape_mount(r"/mnt/mein\040Laufwerk"), "/mnt/mein Laufwerk");
        assert_eq!(unescape_mount(r"/a\b"), r"/a\b");
    }

    #[test]
    fn root_space() {
        let (total, free) = space(Path::new("/")).unwrap();
        assert!(total > 0 && free <= total);
        assert_eq!(space_timeout(Path::new("/")).map(|(t, _)| t), Some(total));
    }

    #[test]
    fn bad_urls_rejected() {
        assert!(mount_url("file:///etc").is_err());
        assert!(mount_url("smb://a\nb").is_err());
    }
}
