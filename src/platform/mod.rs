//! OS shell helpers: path normalization, reveal/open, clipboard, auto-start, power & memory trim.

mod autostart;
mod clipboard;
mod path;
mod shell;

pub use autostart::{is_autostart_enabled, set_autostart};
pub use clipboard::{
    clipboard_sequence_number, copy_to_clipboard, extract_clipboard_download_urls, is_download_url,
    read_clipboard_text,
};
pub use path::{RevealTarget, normalize_native_path, resolve_reveal_target};
pub use shell::{
    cancel_scheduled_shutdown, open_in_editor, open_path, reveal_in_folder,
    reveal_in_folder_with_fallback, schedule_shutdown, show_error_dialog, suspend_system,
    system32_path, trim_process_memory,
};
