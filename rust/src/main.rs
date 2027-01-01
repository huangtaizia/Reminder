#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod autostart;
mod diag;
mod editor;
mod icons;
mod model;
mod popup;
#[cfg(target_os = "linux")]
mod popup_host;
mod scheduler;
#[cfg(target_os = "linux")]
mod service;
mod store;
mod theme;
mod tray_support;
mod updater;

use eframe::egui;

/// Desktop integration id: X11 `WM_CLASS` class / Wayland app id, the base
/// name of the `.desktop` file and of the hicolor icons.
pub const APP_ID: &str = "com.hhv.reminder";

/// winit registers its window class without a background brush. With DWM
/// blur-behind (used for transparent windows), the GDI-painted background of
/// the redirection surface is composited as-is; making it black lets the
/// transparent popup show the desktop/other windows behind it.
#[cfg(windows)]
fn init_transparent_window_class(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut core::ffi::c_void;
    unsafe {
        use windows_sys::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH};
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetClassLongPtrW, GCLP_HBRBACKGROUND};
        let brush = GetStockObject(BLACK_BRUSH);
        SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, brush as isize);
    }
}

#[cfg(not(windows))]
fn init_transparent_window_class(_cc: &eframe::CreationContext<'_>) {}

pub(crate) fn native_options(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    let mut wgpu_setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    // Windows: DirectX 12 with a DirectComposition presentation surface so
    // transparent viewports (the reminder popup) keep their alpha channel.
    #[cfg(windows)]
    {
        wgpu_setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
        wgpu_setup
            .instance_descriptor
            .backend_options
            .dx12
            .presentation_system = eframe::wgpu::Dx12SwapchainKind::DxgiFromVisual;
    }
    // Linux: Vulkan first, OpenGL/EGL as the fallback.
    #[cfg(not(windows))]
    {
        wgpu_setup.instance_descriptor.backends =
            eframe::wgpu::Backends::VULKAN | eframe::wgpu::Backends::GL;
    }
    eframe::NativeOptions {
        viewport,
        wgpu_options: eframe::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(wgpu_setup),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn main() -> eframe::Result {
    // Wayland shows the popup in a helper process (see `popup_host`): this
    // process only shows that popup and never touches the app data.
    #[cfg(target_os = "linux")]
    if let Some(job_path) = popup_host::worker_job_path() {
        return popup_host::run_worker(&job_path);
    }
    // Wayland: the windowless tray service (tray icon, scheduler, popups).
    #[cfg(target_os = "linux")]
    if service::is_service_arg() {
        return service::run_service();
    }

    let state = store::read_state();
    let force_minimized = autostart::has_arg("--minimized");
    let launched_by_autostart = if autostart::has_arg("--autostart") {
        true
    } else {
        // Windows may occasionally launch packaged apps at login without preserving
        // custom args. Treat launches early after OS boot as startup launches.
        state.settings.run_on_startup
            && state.settings.start_minimized
            && std::env::args().count() <= 1
            && autostart::os_uptime_secs() <= 180
    };
    // Without a tray host there would be no way back from a hidden window.
    let tray_available = tray_support::host_available();
    let should_start_hidden =
        (force_minimized || (launched_by_autostart && state.settings.start_minimized)) && tray_available;

    // On Wayland a window cannot be taken off the dock while it exists, so the
    // app runs a windowless tray service and a separate window process. The
    // window process exits when it is hidden to the tray; the service opens a
    // new one on demand.
    #[cfg(target_os = "linux")]
    let ui_stream = {
        if popup::is_wayland() && tray_available {
            if service::is_ui_arg() {
                match service::register_ui() {
                    Ok(Some(stream)) => Some(stream),
                    Ok(None) => return Ok(()),
                    Err(err) => {
                        crate::dlog!("Reminder: cannot reach the tray service: {err}");
                        return Ok(());
                    }
                }
            } else if service::ensure_running() {
                if should_start_hidden {
                    return Ok(());
                }
                match service::register_ui() {
                    Ok(Some(stream)) => Some(stream),
                    Ok(None) => return Ok(()),
                    Err(err) => {
                        crate::dlog!("Reminder: cannot open the window: {err}");
                        None
                    }
                }
            } else {
                crate::dlog!("Reminder: the tray service did not start; running without it");
                None
            }
        } else {
            None
        }
    };

    let icon = app::load_window_icon();
    let viewport = egui::ViewportBuilder::default()
        .with_title("Reminder")
        .with_inner_size([1420.0, 840.0])
        .with_min_inner_size([1360.0, 840.0])
        .with_decorations(false)
        .with_resizable(true)
        .with_transparent(true)
        .with_visible(!should_start_hidden)
        .with_icon(icon);
    // On Linux egui-winit maps the app id to the X11 WM_CLASS class and the
    // Wayland app_id; desktop environments match those against the name of
    // the .desktop file (packaging/linux/com.hhv.reminder.desktop).
    #[cfg(target_os = "linux")]
    let viewport = viewport.with_app_id(APP_ID);

    let options = native_options(viewport);

    eframe::run_native(
        "Reminder",
        options,
        Box::new(move |cc| {
            init_transparent_window_class(cc);
            popup::register_main_window(cc);
            #[cfg(target_os = "linux")]
            let app = app::ReminderApp::new(cc, should_start_hidden, tray_available, ui_stream);
            #[cfg(not(target_os = "linux"))]
            let app = app::ReminderApp::new(cc, should_start_hidden, tray_available);
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    )
}
