//! System tray: closing the window hides it and keeps Loors (triggers, running
//! workflows, loaded model) alive in the background. "Quit" in the tray menu exits.
#[cfg(not(target_os = "linux"))]
use tauri::menu::{Menu, MenuItem};
#[cfg(not(target_os = "linux"))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

#[cfg(not(target_os = "linux"))]
const SHOW_ID: &str = "tray_show";
#[cfg(not(target_os = "linux"))]
const QUIT_ID: &str = "tray_quit";

pub(super) fn show_main(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn install(app: &tauri::App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, SHOW_ID, "Open Loors", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT_ID, "Quit Loors", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("Loors")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            SHOW_ID => show_main(app),
            QUIT_ID => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;

    hide_on_close(app.handle());
    Ok(())
}

fn hide_on_close(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let window = win.clone();
        win.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        });
    }
}

#[cfg(target_os = "linux")]
pub(super) fn install(app: &tauri::App) -> tauri::Result<()> {
    use ksni::TrayMethods;

    let tray = LinuxTray {
        app: app.handle().clone(),
        icon: app.default_window_icon().map(|icon| ksni::Icon {
            width: icon.width() as i32,
            height: icon.height() as i32,
            data: icon
                .rgba()
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| [pixel[3], pixel[0], pixel[1], pixel[2]])
                .collect(),
        }),
    };
    tauri::async_runtime::spawn(async move {
        let app = tray.app.clone();
        match tray.spawn().await {
            Ok(handle) => {
                app.manage(handle);
                let window_app = app.clone();
                let _ = app.run_on_main_thread(move || hide_on_close(&window_app));
            }
            Err(err) => {
                let _ = crate::diagnostics::record(
                    "WARN",
                    "desktop",
                    &format!("System tray unavailable: {err}"),
                );
            }
        }
    });
    Ok(())
}

#[cfg(target_os = "linux")]
struct LinuxTray {
    app: AppHandle,
    icon: Option<ksni::Icon>,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for LinuxTray {
    fn id(&self) -> String {
        "loors".into()
    }

    fn title(&self) -> String {
        "Loors".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon.iter().cloned().collect()
    }

    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || show_main(&app));
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;

        vec![
            StandardItem {
                label: "Open Loors".into(),
                activate: Box::new(|tray: &mut Self, _| tray.activate(0, 0, None)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit Loors".into(),
                activate: Box::new(|tray: &mut Self, _| tray.app.exit(0)),
                ..Default::default()
            }
            .into(),
        ]
    }
}
