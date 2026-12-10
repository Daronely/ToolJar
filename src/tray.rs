//! Notification area (system tray) icon.
//!
//! The icon lives on a dedicated thread that owns a hidden window and pumps
//! its own message queue, so it keeps working when the ToolJar window is
//! hidden. Menu clicks are pushed into a queue that the egui loop drains once
//! per frame.
//!
//! Everything here is best effort: when the icon cannot be created (for
//! example on a non Windows host) [`is_available`] returns `false` and the
//! application simply quits when the window is closed.

use std::collections::VecDeque;
use std::sync::Mutex;

/// Something the user asked for through the tray icon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayEvent {
    /// Bring the main window back to the foreground.
    Show,
    /// Leave ToolJar completely.
    Quit,
}

static QUEUE: Mutex<VecDeque<TrayEvent>> = Mutex::new(VecDeque::new());
static AVAILABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn push(event: TrayEvent) {
    if let Ok(mut queue) = QUEUE.lock() {
        queue.push_back(event);
    }
}

/// Drain every event raised since the last call.
pub fn poll() -> Vec<TrayEvent> {
    match QUEUE.lock() {
        Ok(mut queue) => queue.drain(..).collect(),
        Err(_) => Vec::new(),
    }
}

/// True when a tray icon is currently registered.
pub fn is_available() -> bool {
    AVAILABLE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Remove the tray icon. Called while the application shuts down.
pub fn shutdown() {
    imp::shutdown();
}

/// Create the tray icon. `icon` is the rasterised ToolJar logo.
pub fn init(icon: &std::sync::Arc<egui::IconData>) {
    imp::init(icon);
}

#[cfg(windows)]
mod imp {
    use super::{push, TrayEvent, AVAILABLE};
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::Arc;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
        RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenuEx, TranslateMessage, CS_HREDRAW, HCURSOR, HICON, HMENU,
        IDC_ARROW, MF_SEPARATOR, MF_STRING, MSG, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_COMMAND, WM_CONTEXTMENU,
        WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_USER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    const TRAY_MESSAGE: u32 = WM_APP + 1;
    const ID_OPEN: usize = 1;
    const ID_QUIT: usize = 2;
    const CLASS_NAME: &str = "ToolJarTrayWindow";

    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static TRAY_ICON: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR_CREATED: AtomicIsize = AtomicIsize::new(0);

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Build an `HICON` from 32 bit RGBA pixels.
    unsafe fn hicon_from_rgba(icon: &egui::IconData) -> Option<HICON> {
        let width = icon.width as i32;
        let height = icon.height as i32;
        if width <= 0 || height <= 0 || icon.rgba.len() < (width * height * 4) as usize {
            return None;
        }
        // CreateIcon expects bottom-up BGRA colour bits and a 1bpp AND mask.
        let mut xor = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let src = ((height - 1 - y) * width + x) as usize * 4;
                let dst = (y * width + x) as usize * 4;
                xor[dst] = icon.rgba[src + 2];
                xor[dst + 1] = icon.rgba[src + 1];
                xor[dst + 2] = icon.rgba[src];
                xor[dst + 3] = icon.rgba[src + 3];
            }
        }
        let mask_stride = ((width + 31) / 32) * 4;
        let and = vec![0u8; (mask_stride * height) as usize];
        CreateIcon(
            windows::Win32::Foundation::HINSTANCE::default(),
            width,
            height,
            1,
            32,
            and.as_ptr(),
            xor.as_ptr(),
        )
        .ok()
    }

    unsafe fn notify_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY_MESSAGE,
            hIcon: icon,
            ..Default::default()
        };
        let tip = wide("ToolJar");
        for (slot, value) in data.szTip.iter_mut().zip(tip.iter()) {
            *slot = *value;
        }
        data
    }

    unsafe fn show_menu(hwnd: HWND) {
        let Ok(menu) = CreatePopupMenu() else { return };
        let open = wide("Open ToolJar");
        let quit = wide("Quit ToolJar");
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, PCWSTR(open.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, PCWSTR(quit.as_ptr()));

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        // Required so the menu dismisses correctly when the user clicks away.
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON).0 as u32,
            point.x,
            point.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_USER, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match command.0 as usize {
            ID_OPEN => push(TrayEvent::Show),
            ID_QUIT => push(TrayEvent::Quit),
            _ => {}
        }
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            TRAY_MESSAGE => {
                let event = lparam.0 as u32;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => push(TrayEvent::Show),
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                match (wparam.0 & 0xffff) as usize {
                    ID_OPEN => push(TrayEvent::Show),
                    ID_QUIT => push(TrayEvent::Quit),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            other => {
                let taskbar = TASKBAR_CREATED.load(Ordering::Relaxed) as u32;
                if taskbar != 0 && other == taskbar {
                    // Explorer restarted: put the icon back.
                    let icon = HICON(TRAY_ICON.load(Ordering::Relaxed) as _);
                    if !icon.is_invalid() {
                        let data = notify_data(hwnd, icon);
                        let _ = Shell_NotifyIconW(NIM_ADD, &data);
                    }
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
    }

    pub fn init(icon: &Arc<egui::IconData>) {
        let pixels = icon.clone();
        let spawned = std::thread::Builder::new()
            .name("tooljar-tray".into())
            .spawn(move || unsafe {
                let Ok(module) = GetModuleHandleW(PCWSTR::null()) else { return };
                let instance = windows::Win32::Foundation::HINSTANCE(module.0);
                let class = wide(CLASS_NAME);
                let wnd_class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW,
                    lpfnWndProc: Some(wnd_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT),
                    hInstance: instance,
                    hCursor: LoadCursorW(windows::Win32::Foundation::HINSTANCE::default(), IDC_ARROW)
                        .unwrap_or(HCURSOR::default()),
                    lpszClassName: PCWSTR(class.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassExW(&wnd_class) == 0 {
                    return;
                }

                let Ok(hwnd) = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    PCWSTR(class.as_ptr()),
                    PCWSTR(class.as_ptr()),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    HWND::default(),
                    HMENU::default(),
                    instance,
                    None,
                ) else {
                    return;
                };

                let Some(hicon) = hicon_from_rgba(&pixels) else { return };
                TRAY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
                TRAY_ICON.store(hicon.0 as isize, Ordering::Relaxed);
                let created = wide("TaskbarCreated");
                TASKBAR_CREATED.store(RegisterWindowMessageW(PCWSTR(created.as_ptr())) as isize, Ordering::Relaxed);

                let data = notify_data(hwnd, hicon);
                if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                    AVAILABLE.store(true, Ordering::Relaxed);
                }

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = DestroyIcon(hicon);
                TRAY_HWND.store(0, Ordering::Relaxed);
                AVAILABLE.store(false, Ordering::Relaxed);
            });
        if spawned.is_err() {
            AVAILABLE.store(false, Ordering::Relaxed);
        }
    }

    pub fn shutdown() {
        let raw = TRAY_HWND.load(Ordering::Relaxed);
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as _);
        unsafe {
            let data = notify_data(hwnd, HICON(TRAY_ICON.load(Ordering::Relaxed) as _));
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            let _ = DestroyWindow(hwnd);
        }
        TRAY_HWND.store(0, Ordering::Relaxed);
        AVAILABLE.store(false, Ordering::Relaxed);
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn init(_icon: &std::sync::Arc<egui::IconData>) {}

    pub fn shutdown() {}
}
