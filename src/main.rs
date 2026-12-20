mod config;
mod llm;
mod markup;
mod ui;
mod x11;

fn main() -> gtk::glib::ExitCode {
    // `askbar` toggles the window (starting it if needed).
    // `askbar --background` starts it hidden, for autostart.
    // `askbar --ask "question"` prints the answer in the terminal.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--ask") {
        return ask_cli(&args[i + 1..].join(" "));
    }
    let background = args.iter().any(|a| a == "--background");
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

fn ask_cli(question: &str) -> gtk::glib::ExitCode {
    use std::io::Write;
    let cfg = match config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config: {e} ({})", config::path().display());
            return gtk::glib::ExitCode::FAILURE;
        }
    };
    let mut info = config::SystemInfo::detect();
    info.apply(&cfg.context);
    let system = config::system_prompt(&info, cfg.context.notes.as_deref());
    let res = llm::ask(cfg.profile(), &system, question, |t| {
        print!("{t}");
        let _ = std::io::stdout().flush();
        true
    });
    println!();
    match res {
        Ok(()) => gtk::glib::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            gtk::glib::ExitCode::FAILURE
        }
    }
}
