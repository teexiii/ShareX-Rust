//! `sharexcli`: ShareX's uploads, destinations and routes for scripts and agents. A console program that never opens
//! a window or needs a display.

fn main() {
    sharex_core::sys::restrict_dll_search_path();
    // SAFETY: nothing has started a thread yet.
    unsafe { sharexcli::install::point_at_own_launcher() };
    std::process::exit(sharexcli::agent::run(std::env::args_os().skip(1).collect()));
}
