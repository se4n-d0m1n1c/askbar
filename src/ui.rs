use crate::config::{self, SystemInfo};
use crate::llm;
use crate::markup::{self, Seg};
use crate::x11::X;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const WIDTH: i32 = 520;
const MARGIN: i32 = 12;

const CSS: &str = r#"
window.askbar { background: transparent; }
.panel {
  background: #1c1c1e;
  border: 1px solid #343437;
  border-radius: 10px;
  color: #dcdcde;
}
.panel entry {
  background: transparent;
  border: none;
  box-shadow: none;
  outline: none;
  min-height: 0;
  padding: 12px 14px;
  font-size: 15px;
  color: #f2f2f2;
}
.answer { border-top: 1px solid #2a2a2d; }
.answer-inner { padding: 12px 14px 14px 14px; }
.answer label { font-size: 13.5px; }
.code {
  font-family: monospace;
  font-size: 13px;
  background: #121214;
  border-radius: 6px;
  padding: 8px 10px;
  color: #ececec;
}
.code:hover { background: #19191c; }
.code.copied { background: #1d261d; }
.err { color: #c98a8a; }
"#;

enum Msg {
    Text(u64, String),
    Done(u64),
    Err(u64, String),
}

struct Ui {
    window: gtk::ApplicationWindow,
    entry: gtk::Entry,
    spinner: gtk::Spinner,
    scroller: gtk::ScrolledWindow,
    answer_box: gtk::Box,
    rendered: RefCell<Vec<(bool, gtk::Label)>>, // (is_code, label)
    answer: RefCell<String>,
    generation: Arc<AtomicU64>,
    tx: async_channel::Sender<Msg>,
    x: Option<X>,
    info: SystemInfo,
    was_active: Cell<bool>,
}

pub fn run(background: bool) -> glib::ExitCode {
    let app = gtk::Application::builder().application_id("io.github.askbar").build();
    let ui: Rc<RefCell<Option<Rc<Ui>>>> = Rc::default();

    app.connect_startup(|app| {
        std::mem::forget(app.hold()); // stay alive while hidden
        let css = gtk::CssProvider::new();
        css.load_from_string(CSS);
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().expect("no display"),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });

    let first = Cell::new(true);
    app.connect_activate(move |app| {
        let u = ui.borrow_mut().get_or_insert_with(|| build(app)).clone();
        if first.replace(false) && background {
            return;
        }
        u.toggle();
    });

    let argv0 = std::env::args().next().unwrap_or_default();
    app.run_with_args(&[argv0])
}

fn build(app: &gtk::Application) -> Rc<Ui> {
    let _ = config::load(); // writes the template on first run
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("askbar")
        .decorated(false)
        .resizable(false)
        .css_classes(["askbar"])
        .build();

    let entry = gtk::Entry::builder().has_frame(false).hexpand(true).build();
    let spinner = gtk::Spinner::builder().margin_end(14).visible(false).build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    top.append(&entry);
    top.append(&spinner);

    let answer_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["answer-inner"])
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(440)
        .css_classes(["answer"])
        .child(&answer_box)
        .visible(false)
        .build();

    let panel = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .width_request(WIDTH)
        .css_classes(["panel"])
        .build();
    panel.append(&top);
    panel.append(&scroller);
    window.set_child(Some(&panel));

    let (tx, rx) = async_channel::unbounded();
    let u = Rc::new(Ui {
        window,
        entry,
        spinner,
        scroller,
        answer_box,
        rendered: RefCell::default(),
        answer: RefCell::default(),
        generation: Arc::default(),
        tx,
        x: X::connect(),
        info: SystemInfo::detect(),
        was_active: Cell::new(false),
    });

    // Stream messages from worker threads, batching whatever has piled up.
    let w = Rc::downgrade(&u);
    glib::spawn_future_local(async move {
        while let Ok(first) = rx.recv().await {
            let Some(u) = w.upgrade() else { break };
            let mut batch = vec![first];
            while let Ok(m) = rx.try_recv() {
                batch.push(m);
            }
            u.handle(batch);
        }
    });

    let w = Rc::downgrade(&u);
    u.entry.connect_activate(move |e| {
        if let Some(u) = w.upgrade() {
            u.ask(e.text().trim().to_string());
        }
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let w = Rc::downgrade(&u);
    keys.connect_key_pressed(move |_, key, _, mods| {
        let Some(u) = w.upgrade() else { return glib::Propagation::Proceed };
        if key == gdk::Key::Escape {
            u.window.set_visible(false);
            return glib::Propagation::Stop;
        }
        let ctrl_c = mods.contains(gdk::ModifierType::CONTROL_MASK) && (key == gdk::Key::c || key == gdk::Key::C);
        if ctrl_c && !u.has_selection() && !u.answer.borrow().trim().is_empty() {
            u.copy_primary();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    u.window.add_controller(keys);

    // Hide when focus moves elsewhere.
    let w = Rc::downgrade(&u);
    u.window.connect_is_active_notify(move |win| {
        let Some(u) = w.upgrade() else { return };
        if win.is_active() {
            u.was_active.set(true);
        } else if u.was_active.replace(false) {
            win.set_visible(false);
        }
    });

    let w = Rc::downgrade(&u);
    u.window.connect_map(move |_| {
        let w = w.clone();
        glib::idle_add_local_once(move || {
            if let Some(u) = w.upgrade() {
                u.place();
            }
        });
    });

    u
}

impl Ui {
    fn toggle(&self) {
        if self.window.is_visible() && self.window.is_active() {
            self.window.set_visible(false);
        } else {
            self.window.present();
            self.place();
            self.entry.grab_focus();
            self.entry.select_region(0, -1);
        }
    }

    /// Top-right corner of the monitor's work area (panels excluded).
    fn place(&self) {
        let (Some(x), Some(surface)) = (&self.x, self.window.surface()) else { return };
        let Some(xs) = surface.downcast_ref::<gdk4_x11::X11Surface>() else { return };
        let display = WidgetExt::display(&self.window);
        let Some(mon) = display.monitor_at_surface(&surface) else { return };
        let area = mon
            .downcast_ref::<gdk4_x11::X11Monitor>()
            .map(|m| m.workarea())
            .unwrap_or_else(|| mon.geometry());
        let scale = self.window.scale_factor();
        let width = self.window.width().max(WIDTH);
        let px = (area.x() + area.width() - width - MARGIN) * scale;
        let py = (area.y() + MARGIN) * scale;
        xs.set_skip_taskbar_hint(true);
        xs.set_skip_pager_hint(true);
        x.place_and_focus(xs.xid() as u32, px, py);
    }

    fn has_selection(&self) -> bool {
        if self.entry.selection_bounds().is_some() {
            return true;
        }
        self.rendered.borrow().iter().any(|(_, l)| l.selection_bounds().is_some())
    }

    fn ask(&self, question: String) {
        if question.is_empty() {
            return;
        }
        let my = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.answer.borrow_mut().clear();
        self.clear_answer();

        let cfg = match config::load() {
            Ok(c) => c,
            Err(e) => {
                self.show_error(&format!("{e}\n{}", config::path().display()));
                return;
            }
        };
        let mut info = self.info.clone();
        info.apply(&cfg.context);
        let system = config::system_prompt(&info, cfg.context.notes.as_deref());
        let profile = cfg.profile().clone();

        self.spinner.set_visible(true);
        self.spinner.start();
        let tx = self.tx.clone();
        let generation = self.generation.clone();
        std::thread::spawn(move || {
            let res = llm::ask(&profile, &system, &question, |t| {
                generation.load(Ordering::SeqCst) == my && tx.send_blocking(Msg::Text(my, t.to_string())).is_ok()
            });
            let end = match res {
                Ok(()) => Msg::Done(my),
                Err(e) => Msg::Err(my, format!("{e} · {}", host_of(&profile.base_url))),
            };
            let _ = tx.send_blocking(end);
        });
    }

    fn handle(&self, batch: Vec<Msg>) {
        let current = self.generation.load(Ordering::SeqCst);
        let mut changed = false;
        for m in batch {
            match m {
                Msg::Text(g, t) if g == current => {
                    self.answer.borrow_mut().push_str(&t);
                    changed = true;
                }
                Msg::Done(g) if g == current => self.stop_spinner(),
                Msg::Err(g, e) if g == current => {
                    self.stop_spinner();
                    self.show_error(&e);
                }
                _ => {}
            }
        }
        if changed {
            self.render();
        }
    }

    fn stop_spinner(&self) {
        self.spinner.stop();
        self.spinner.set_visible(false);
    }

    fn clear_answer(&self) {
        while let Some(c) = self.answer_box.first_child() {
            self.answer_box.remove(&c);
        }
        self.rendered.borrow_mut().clear();
        self.scroller.set_visible(false);
    }

    fn show_error(&self, e: &str) {
        let l = label();
        l.set_text(e);
        l.add_css_class("err");
        self.answer_box.append(&l);
        self.scroller.set_visible(true);
    }

    /// Update labels in place; only rebuild from the first segment whose kind changed.
    fn render(&self) {
        let segs = markup::segments(&self.answer.borrow());
        let mut rendered = self.rendered.borrow_mut();
        for (i, seg) in segs.iter().enumerate() {
            let is_code = matches!(seg, Seg::Code(_));
            if rendered.get(i).is_some_and(|(c, _)| *c != is_code) {
                for (_, l) in rendered.drain(i..) {
                    self.answer_box.remove(&l);
                }
            }
            if rendered.len() == i {
                let l = if is_code { self.code_label() } else { label() };
                self.answer_box.append(&l);
                rendered.push((is_code, l));
            }
            let l = &rendered[i].1;
            match seg {
                Seg::Code(c) if l.text() != *c => l.set_text(c),
                Seg::Text(m) if l.label() != *m => l.set_markup(m),
                _ => {}
            }
        }
        self.scroller.set_visible(!segs.is_empty());
    }

    fn code_label(&self) -> gtk::Label {
        let l = label();
        l.set_selectable(false);
        l.set_wrap_mode(gtk::pango::WrapMode::Char);
        l.add_css_class("code");
        l.set_cursor_from_name(Some("pointer"));
        let click = gtk::GestureClick::new();
        let weak = l.downgrade();
        click.connect_released(move |_, _, _, _| {
            if let Some(l) = weak.upgrade() {
                copy(&l.text());
                flash(&l);
            }
        });
        l.add_controller(click);
        l
    }

    fn copy_primary(&self) {
        copy(&markup::primary_copy(&self.answer.borrow()));
        if let Some((_, l)) = self.rendered.borrow().iter().find(|(c, _)| *c) {
            flash(l);
        }
    }
}

fn label() -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .focusable(false)
        .build()
}

fn copy(text: &str) {
    if let Some(d) = gdk::Display::default() {
        d.clipboard().set_text(text);
    }
}

fn flash(l: &gtk::Label) {
    l.add_css_class("copied");
    let weak = l.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
        if let Some(l) = weak.upgrade() {
            l.remove_css_class("copied");
        }
    });
}

fn host_of(url: &str) -> String {
    let s = url.split("://").nth(1).unwrap_or(url);
    s.split('/').next().unwrap_or(s).to_string()
}
