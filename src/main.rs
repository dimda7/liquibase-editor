//! Launches the Liquibase changelog editor.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod changelog;
mod filesystem;
mod liquibase;
mod path;
mod project;
mod storage;
mod ui;
mod worker;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default().with_inner_size([1200.0, 800.0]),
        ..Default::default()
    };

    let result = eframe::run_native(
        "Liquibase ChangeSet Editor",
        options,
        Box::new(|context| Ok(Box::new(app::Editor::new(&context.egui_ctx)))),
    );
    #[cfg(windows)]
    if let Err(error) = &result {
        show_startup_error(error);
    }
    result
}

#[cfg(windows)]
fn show_startup_error(error: &eframe::Error) {
    use std::{ffi::c_void, ptr};

    #[link(name = "user32")]
    unsafe extern "system" {
        #[link_name = "MessageBoxW"]
        fn message_box(window: *mut c_void, text: *const u16, title: *const u16, flags: u32)
        -> i32;
    }

    const MB_ICONERROR: u32 = 0x10;
    let text: Vec<u16> = format!("Не удалось запустить программу.\r\n\r\n{error}\0")
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Liquibase ChangeSet Editor\0".encode_utf16().collect();

    // SAFETY: Both UTF-16 strings are NUL-terminated and live until the call
    // returns. A null window handle is valid for an unowned message box.
    if unsafe { message_box(ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_ICONERROR) } == 0 {
        eprintln!("Не удалось показать ошибку запуска: {error}");
    }
}
