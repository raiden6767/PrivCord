#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Older and low-memory Linux machines (integrated graphics, 4 GB) can freeze the whole desktop under WebKitGTK's GPU
    // buffer renderer, even with the app idle. Software buffer sharing is the well-known safe setting; a person who set
    // these variables themselves keeps their choice.
    #[cfg(target_os = "linux")]
    for (name, value) in [
        ("WEBKIT_DISABLE_DMABUF_RENDERER", "1"),
        ("WEBKIT_DISABLE_COMPOSITING_MODE", "1"),
    ] {
        if std::env::var_os(name).is_none() {
            std::env::set_var(name, value);
        }
    }
    duochat_lib::run()
}
