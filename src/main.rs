mod config;
mod llm;
mod markup;
mod ui;
mod x11;

fn main() -> gtk::glib::ExitCode {
    // `askbar` toggles the window (starting it if needed).
    // `askbar --background` starts it hidden, for autostart.
    let background = std::env::args().any(|a| a == "--background");
    // A small text window doesn't need the GPU. Skipping GL avoids loading
    // Mesa + LLVM (~60 MB), keeping askbar well under 100 MB.
    for (k, v) in [("GDK_DISABLE", "gl,vulkan"), ("GSK_RENDERER", "cairo")] {
        if std::env::var_os(k).is_none() {
            // SAFETY: single-threaded, before GTK starts.
            unsafe { std::env::set_var(k, v) };
        }
    }
    ui::run(background)
}
