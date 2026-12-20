//! X11-only window placement and focus. Wayland (layer-shell) can replace this module later.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;

pub struct X {
    conn: RustConnection,
    root: Window,
    net_active: Atom,
    net_state: Atom,
    net_above: Atom,
}

fn atom(c: &RustConnection, name: &[u8]) -> Option<Atom> {
    Some(c.intern_atom(false, name).ok()?.reply().ok()?.atom)
}

impl X {
    pub fn connect() -> Option<X> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen].root;
        Some(X {
            net_active: atom(&conn, b"_NET_ACTIVE_WINDOW")?,
            net_state: atom(&conn, b"_NET_WM_STATE")?,
            net_above: atom(&conn, b"_NET_WM_STATE_ABOVE")?,
            conn,
            root,
        })
    }

    fn to_root(&self, win: Window, kind: Atom, data: [u32; 5]) {
        let ev = ClientMessageEvent::new(32, win, kind, data);
        let _ = self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ev,
        );
    }

    /// Move to (x, y), keep above other windows and take focus.
    pub fn place_and_focus(&self, win: Window, x: i32, y: i32) {
        let _ = self.conn.configure_window(win, &ConfigureWindowAux::new().x(x).y(y));
        self.to_root(win, self.net_state, [1, self.net_above, 0, 1, 0]); // 1 = add
        self.to_root(win, self.net_active, [2, 0, 0, 0, 0]); // 2 = pager: always honoured
        let _ = self.conn.flush();
    }
}
