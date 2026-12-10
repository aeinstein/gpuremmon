//! Desktop-Widget-Modus: Das Fenster bleibt in der Z-Order immer ganz unten,
//! drängt sich nie nach vorne und übersteht „Desktop anzeigen“.
//!
//! - Linux/X11: erledigt `main.rs` über den Fenstertyp `_NET_WM_WINDOW_TYPE_DESKTOP`
//!   und `_NET_WM_STATE_BELOW` (der Fenstermanager setzt das um).
//! - Linux/Wayland: normale Fenster können ihre Stapelposition nicht steuern → keine Wirkung.
//! - macOS: Fensterebene knapp über den Schreibtisch-Symbolen, auf allen Spaces,
//!   `stationary` (bleibt bei „Schreibtisch anzeigen“/Mission Control stehen),
//!   App ohne Dock-Symbol.
//!
//! Windows:
//! - eigene Fensterprozedur vor die von winit gehängt: `WM_WINDOWPOSCHANGING`
//!   erzwingt `HWND_BOTTOM`, `WM_MOUSEACTIVATE` liefert `MA_NOACTIVATE`,
//!   `WM_STYLECHANGING` hält `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` gesetzt;
//! - das Fenster wird dem Desktop (`Progman`) als Besitzer unterstellt, damit es
//!   bei Win+D nicht mit ausgeblendet wird;
//! - Rückfallebene: Wird der Desktop (`Progman`/`WorkerW`) Vordergrundfenster,
//!   blendet ein WinEvent-Hook das Widget ohne Aktivierung wieder ein.

#[cfg(windows)]
mod imp {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, EVENT_SYSTEM_FOREGROUND, FindWindowW, GWL_EXSTYLE, GWLP_HWNDPARENT,
        GWLP_WNDPROC, GetClassNameW, GetCursorPos, GetWindowLongPtrW, GetWindowRect, HWND_BOTTOM,
        IsIconic, IsWindowVisible, MA_NOACTIVATE, PostMessageW, STYLESTRUCT, SW_SHOWNOACTIVATE,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, WINDOWPOS, WINEVENT_OUTOFCONTEXT, WM_APP, WM_MOUSEACTIVATE, WM_STYLECHANGING,
        WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING, WNDPROC, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW,
    };

    /// Ursprüngliche Fensterprozedur (von winit)
    static ORIG_PROC: AtomicIsize = AtomicIsize::new(0);
    /// HWND des Widgets
    static WIDGET: AtomicIsize = AtomicIsize::new(0);
    /// Gesetzt, während `sink` das Fenster selbst nach unten schiebt
    static SINKING: AtomicBool = AtomicBool::new(false);

    /// Nachgereichte Aufforderung, das Fenster wieder nach unten zu schieben
    const WM_SINK: u32 = WM_APP + 0x51;

    /// Laufendes Ziehen: Größe ändern?, Mauszeiger und Fensterrechteck beim Start
    static DRAG: Mutex<Option<(bool, POINT, RECT)>> = Mutex::new(None);

    const EX_FORCE: u32 = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;

    fn widget() -> Option<HWND> {
        let w = WIDGET.load(Ordering::Relaxed) as HWND;
        (!w.is_null()).then_some(w)
    }

    fn cursor() -> POINT {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        p
    }

    /// Eigenes Verschieben/Größe ändern: Windows' Schleife dafür (winits
    /// `drag_window`/`drag_resize_window`) startet bei einem nie aktivierten Fenster nicht.
    pub fn drag(phase: super::Drag) -> bool {
        let Some(w) = widget() else {
            return false;
        };
        let mut st = DRAG.lock().unwrap_or_else(|e| e.into_inner());
        match phase {
            super::Drag::BeginMove | super::Drag::BeginResize => {
                let mut r = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                unsafe { GetWindowRect(w, &mut r) };
                let resize = matches!(phase, super::Drag::BeginResize);
                *st = Some((resize, cursor(), r));
            }
            super::Drag::Update { min } => {
                if let Some((resize, c0, r0)) = *st {
                    let c = cursor();
                    let (dx, dy) = (c.x - c0.x, c.y - c0.y);
                    let (x, y, cx, cy, flags) = if resize {
                        let cx = (r0.right - r0.left + dx).max(min[0]);
                        let cy = (r0.bottom - r0.top + dy).max(min[1]);
                        (0, 0, cx, cy, SWP_NOMOVE)
                    } else {
                        (r0.left + dx, r0.top + dy, 0, 0, SWP_NOSIZE)
                    };
                    unsafe {
                        SetWindowPos(
                            w,
                            std::ptr::null_mut(),
                            x,
                            y,
                            cx,
                            cy,
                            flags | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            super::Drag::End => *st = None,
        }
        true
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Fenster ans untere Ende der Z-Order schieben, ohne es zu aktivieren.
    fn sink(hwnd: HWND) {
        SINKING.store(true, Ordering::Relaxed);
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        SINKING.store(false, Ordering::Relaxed);
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            // Z-Order-Wünsche gleich umbiegen …
            WM_WINDOWPOSCHANGING => {
                let pos = unsafe { &mut *(lp as *mut WINDOWPOS) };
                if pos.flags & SWP_NOZORDER == 0 {
                    pos.hwndInsertAfter = HWND_BOTTOM;
                }
            }
            // … und weil Windows das nicht in jedem Fall übernimmt (z. B. bei
            // BringWindowToTop), nach jeder Z-Order-Änderung wieder nach unten.
            WM_WINDOWPOSCHANGED => {
                let pos = unsafe { &*(lp as *const WINDOWPOS) };
                if pos.flags & SWP_NOZORDER == 0 && !SINKING.load(Ordering::Relaxed) {
                    unsafe { PostMessageW(hwnd, WM_SINK, 0, 0) };
                }
            }
            WM_SINK => {
                sink(hwnd);
                return 0;
            }
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_STYLECHANGING if wp as i32 == GWL_EXSTYLE => {
                let st = unsafe { &mut *(lp as *mut STYLESTRUCT) };
                st.styleNew = (st.styleNew | EX_FORCE) & !WS_EX_APPWINDOW;
            }
            _ => {}
        }
        // Safety: ORIG_PROC enthält die vorher installierte, gültige Fensterprozedur.
        let orig: WNDPROC = unsafe { std::mem::transmute(ORIG_PROC.load(Ordering::Relaxed)) };
        unsafe { CallWindowProcW(orig, hwnd, msg, wp, lp) }
    }

    unsafe extern "system" fn on_foreground(
        _hook: HWINEVENTHOOK,
        _event: u32,
        hwnd: HWND,
        _id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let mut buf = [0u16; 32];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        let class = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        if class != "WorkerW" && class != "Progman" {
            return;
        }
        let Some(w) = widget() else {
            return;
        };
        unsafe {
            if IsIconic(w) != 0 || IsWindowVisible(w) == 0 {
                ShowWindow(w, SW_SHOWNOACTIVATE);
            }
        }
        sink(w);
    }

    pub fn attach(hwnd: isize) {
        let h = hwnd as HWND;
        if h.is_null() || WIDGET.swap(hwnd, Ordering::Relaxed) != 0 {
            return;
        }
        unsafe {
            // Fensterprozedur einhängen
            let proc_fn: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = wndproc;
            let orig = SetWindowLongPtrW(h, GWLP_WNDPROC, proc_fn as usize as isize);
            ORIG_PROC.store(orig, Ordering::Relaxed);

            // Erweiterte Stile: nie aktivieren, kein Taskleisten-/Alt-Tab-Eintrag
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(
                h,
                GWL_EXSTYLE,
                ((ex | EX_FORCE) & !WS_EX_APPWINDOW) as isize,
            );

            // Dem Desktop unterstellen → übersteht Win+D
            let progman = FindWindowW(wide("Progman").as_ptr(), std::ptr::null());
            if !progman.is_null() {
                SetWindowLongPtrW(h, GWLP_HWNDPARENT, progman as isize);
            }

            sink(h);

            // Rückfallebene für Win+D
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                std::ptr::null_mut(),
                Some(on_foreground),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowLevelForKey(key: i32) -> i32;
    }
    const K_CG_DESKTOP_ICON_WINDOW_LEVEL_KEY: i32 = 18;

    const CAN_JOIN_ALL_SPACES: usize = 1 << 0;
    const STATIONARY: usize = 1 << 4;
    const IGNORES_CYCLE: usize = 1 << 6;
    const ACTIVATION_POLICY_ACCESSORY: isize = 1;

    pub fn attach(ns_view: *mut std::ffi::c_void) {
        let view = ns_view.cast::<AnyObject>();
        if view.is_null() {
            return;
        }
        // Safety: `ns_view` ist die gültige NSView des Hauptfensters; alle Aufrufe
        // erfolgen auf dem Hauptthread (eframe-Erzeugungs-Callback).
        unsafe {
            let window: *mut AnyObject = msg_send![view, window];
            if window.is_null() {
                return;
            }
            // Unter allen normalen Fenstern, aber über den Schreibtisch-Symbolen
            // (sonst schluckt der Finder-Schreibtisch die Klicks).
            let level = CGWindowLevelForKey(K_CG_DESKTOP_ICON_WINDOW_LEVEL_KEY) as isize + 1;
            let _: () = msg_send![window, setLevel: level];
            let behavior = CAN_JOIN_ALL_SPACES | STATIONARY | IGNORES_CYCLE;
            let _: () = msg_send![window, setCollectionBehavior: behavior];

            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: bool = msg_send![app, setActivationPolicy: ACTIVATION_POLICY_ACCESSORY];
        }
    }
}

/// Phase beim Verschieben (Kopfzeile) bzw. Größe ändern (Eckgriff)
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Drag {
    BeginMove,
    BeginResize,
    /// Mauszeiger gewandert; `min`: Mindestgröße des Fensters in Pixeln
    Update {
        min: [i32; 2],
    },
    End,
}

/// Verschiebt bzw. vergrößert das Widget selbst (Windows-Widget-Modus). `false`:
/// hier nicht zuständig, der Aufrufer nutzt das System (`StartDrag`/`BeginResize`).
pub fn drag(phase: Drag) -> bool {
    #[cfg(windows)]
    return imp::drag(phase);
    #[cfg(not(windows))]
    {
        let _ = phase;
        false
    }
}

/// Macht das Hauptfenster zum Desktop-Widget (Windows, macOS; unter Linux/X11
/// über den Fenstertyp beim Erzeugen, siehe `main.rs`).
pub fn attach(handle: &impl raw_window_handle::HasWindowHandle) {
    let Ok(h) = handle.window_handle() else {
        return;
    };
    match h.as_raw() {
        #[cfg(windows)]
        raw_window_handle::RawWindowHandle::Win32(w) => imp::attach(w.hwnd.get()),
        #[cfg(target_os = "macos")]
        raw_window_handle::RawWindowHandle::AppKit(w) => imp::attach(w.ns_view.as_ptr()),
        _ => {}
    }
}
