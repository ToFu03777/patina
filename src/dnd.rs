//! Dateien aus Patina in andere Programme ziehen (Wayland). winit kann nur Ablegen empfangen, also
//! hängen wir eine eigene Ereignis-Schlange an winits wl_display und starten das Ziehen selbst.
use std::{
    fs::File,
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, Ordering::Relaxed},
        Arc,
    },
    thread,
};
use wayland_client::{
    backend::{Backend, ObjectId},
    globals::{registry_queue_init, GlobalListContents},
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::WlDataOffer,
        wl_data_source::{self, WlDataSource},
        wl_pointer::{self, WlPointer},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
};

pub struct Dnd {
    conn: Connection,
    qh: QueueHandle<State>,
    mgr: WlDataDeviceManager,
    dev: WlDataDevice,
    surface: WlSurface,
    /// Serial des letzten Maustastendrucks: der Compositor erlaubt das Ziehen nur damit
    serial: Arc<AtomicU32>,
}

pub struct State {
    serial: Arc<AtomicU32>,
}

/// None unter X11 oder wenn der Compositor kein Ziehen anbietet
pub fn init(cc: &eframe::CreationContext) -> Option<Dnd> {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    let RawDisplayHandle::Wayland(d) = cc.display_handle().ok()?.as_raw() else { return None };
    let RawWindowHandle::Wayland(w) = cc.window_handle().ok()?.as_raw() else { return None };
    // SAFETY: wl_display und wl_surface gehören winit und leben so lange wie das Fenster, also wie der Prozess
    let conn = Connection::from_backend(unsafe { Backend::from_foreign_display(d.display.as_ptr().cast()) });
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast()) }.ok()?;
    let surface = WlSurface::from_id(&conn, id).ok()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).ok()?;
    let qh = queue.handle();
    let seat: WlSeat = globals.bind(&qh, 1..=5, ()).ok()?;
    let mgr: WlDataDeviceManager = globals.bind(&qh, 3..=3, ()).ok()?;
    let dev = mgr.get_data_device(&seat, &qh, ());
    let pointer = seat.get_pointer(&qh, ());
    let serial = Arc::new(AtomicU32::new(0));
    let mut st = State { serial: serial.clone() };
    thread::spawn(move || {
        let _keep = (seat, pointer);
        while queue.blocking_dispatch(&mut st).is_ok() {}
    });
    Some(Dnd { conn, qh, mgr, dev, surface, serial })
}

impl Dnd {
    /// Ziehen an den Compositor übergeben; das Ziel bekommt die Dateien als text/uri-list (Kopieren)
    pub fn start(&self, paths: &[PathBuf]) {
        let src = self.mgr.create_data_source(&self.qh, Arc::new(uri_list(paths).into_bytes()));
        src.offer("text/uri-list".into());
        src.set_actions(DndAction::Copy);
        self.dev.start_drag(Some(&src), &self.surface, None, self.serial.load(Relaxed));
        let _ = self.conn.flush();
    }
}

fn uri_list(paths: &[PathBuf]) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::new();
    for p in paths {
        s.push_str("file://");
        for &b in p.as_os_str().as_bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => s.push(b as char),
                _ => s.push_str(&format!("%{b:02X}")),
            }
        }
        s.push_str("\r\n");
    }
    s
}

impl Dispatch<WlDataSource, Arc<Vec<u8>>> for State {
    fn event(_: &mut Self, src: &WlDataSource, ev: wl_data_source::Event, data: &Arc<Vec<u8>>, _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            wl_data_source::Event::Send { fd, .. } => {
                let _ = File::from(fd).write_all(data);
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => src.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(st: &mut Self, _: &WlPointer, ev: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button { serial, state: WEnum::Value(wl_pointer::ButtonState::Pressed), .. } = ev {
            st.serial.store(serial, Relaxed);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(_: &mut Self, _: &WlDataDevice, ev: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // Angebote anderer Programme liest winit selbst; unsere Kopien gleich wieder freigeben
        match ev {
            wl_data_device::Event::Selection { id: Some(o) } | wl_data_device::Event::Enter { id: Some(o), .. } => o.destroy(),
            _ => {}
        }
    }
    wayland_client::event_created_child!(State, WlDataDevice, [wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ())]);
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

macro_rules! ignore {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for State {
            fn event(_: &mut Self, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore!(WlSeat, WlDataDeviceManager, WlDataOffer);

#[cfg(test)]
mod tests {
    #[test]
    fn uri_list_escapes() {
        let l = super::uri_list(&["/home/a/Ä b.txt".into(), "/x".into()]);
        assert_eq!(l, "file:///home/a/%C3%84%20b.txt\r\nfile:///x\r\n");
    }
}
