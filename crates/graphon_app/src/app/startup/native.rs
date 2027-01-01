//! A temporary opaque child of the *same* HWND, not a second application
//! window. It needs no GPU device, takes no focus and paints synchronously
//! before scene parsing starts. The parent owns all frame, focus and quit
//! semantics. Only the winit thread creates, resizes and destroys this HWND.
use std::{
    ptr::{null, null_mut},
    sync::{Arc, OnceLock},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

const CLASS: *const u16 = w!("GraphonEditorStartupSurface1");
pub(super) struct Overlay {
    hwnd: HWND,
    _parent: Arc<Window>,
}

impl Overlay {
    pub(super) fn new(window: &Arc<Window>) -> Option<Self> {
        let RawWindowHandle::Win32(raw) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        let parent = raw.hwnd.get() as HWND;
        // SAFETY: class data/static strings outlive its registration. Parent
        // belongs to this GUI thread and remains alive until the child drops.
        unsafe {
            let instance = GetModuleHandleW(null());
            static REGISTERED: OnceLock<bool> = OnceLock::new();
            if !REGISTERED.get_or_init(|| {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    hInstance: instance,
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    lpszClassName: CLASS,
                    ..std::mem::zeroed()
                };
                RegisterClassW(&class) != 0
            }) {
                log::warn!("Не удалось зарегистрировать загрузочное окно");
                return None;
            }
            let mut r = std::mem::zeroed();
            GetClientRect(parent, &mut r);
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY,
                CLASS,
                w!("GraphonEngine"),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                r.right.max(1),
                r.bottom.max(1),
                parent,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                log::warn!("Не удалось создать загрузочное окно");
                return None;
            }
            Some(Self {
                hwnd,
                _parent: window.clone(),
            })
        }
    }

    pub(super) fn paint_now(&self) -> bool {
        unsafe {
            RedrawWindow(
                self.hwnd,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_UPDATENOW,
            ) != 0
                && GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) & 2 != 0
                && IsWindowVisible(self.hwnd) != 0
        }
    }

    pub(super) fn preparing_frame(&self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 1);
        }
        self.paint_now();
    }

    pub(super) fn failed(&self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 4);
        }
        self.paint_now();
    }

    pub(super) fn resize(&self, width: u32, height: u32) {
        unsafe {
            SetWindowPos(
                self.hwnd,
                null_mut(),
                0,
                0,
                width.min(i32::MAX as u32) as i32,
                height.min(i32::MAX as u32) as i32,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE,
            );
            InvalidateRect(self.hwnd, null(), 0);
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

fn caption(hdc: HDC, area: RECT, label: &str, point_size: i32, color: u32, format: u32) {
    // All GDI resources below belong to the currently executing WM_PAINT.
    unsafe {
        let dpi = GetDeviceCaps(hdc, LOGPIXELSY as i32).max(96);
        let font = CreateFontW(
            -(point_size * dpi / 72),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            w!("Segoe UI"),
        );
        let old = if font.is_null() {
            null_mut()
        } else {
            SelectObject(hdc, font)
        };
        let text: Vec<u16> = label.encode_utf16().collect();
        let mut r = area;
        SetTextColor(hdc, color);
        DrawTextW(
            hdc,
            text.as_ptr(),
            text.len() as i32,
            &mut r,
            format | DT_SINGLELINE | DT_NOPREFIX,
        );
        if !font.is_null() {
            SelectObject(hdc, old);
            DeleteObject(font);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: system-provided HWND and paint context valid within this call.
    unsafe {
        match message {
            WM_ERASEBKGND => 1,
            WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
            WM_PAINT => {
                let mut paint: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut paint);
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut r);
                SetDCBrushColor(dc, 0x00252220);
                FillRect(dc, &r, GetStockObject(DC_BRUSH));
                SetBkMode(dc, TRANSPARENT as i32);
                let mid = r.bottom / 2;
                caption(
                    dc,
                    RECT { bottom: mid, ..r },
                    "GraphonEngine",
                    23,
                    0x00ecebe8,
                    DT_CENTER | DT_BOTTOM,
                );
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                let phase = if state & 4 != 0 {
                    "Ошибка запуска рендера. Закройте окно и проверьте журнал."
                } else if state & 1 == 0 {
                    "Загрузка сцены…"
                } else {
                    "Подготовка первого кадра…"
                };
                caption(
                    dc,
                    RECT { top: mid + 8, ..r },
                    phase,
                    11,
                    0x00bbb8b4,
                    DT_CENTER | DT_TOP,
                );
                caption(
                    dc,
                    RECT {
                        right: r.right - 12,
                        top: 8,
                        ..r
                    },
                    "×",
                    15,
                    0x00bbb8b4,
                    DT_RIGHT | DT_TOP,
                );
                if EndPaint(hwnd, &paint) != 0 && !dc.is_null() && r.right > 0 && r.bottom > 0 {
                    let phase = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, phase | 2);
                }
                0
            }
            WM_LBUTTONUP => {
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut r);
                let x = l as i16 as i32;
                let y = (l >> 16) as i16 as i32;
                if x >= r.right - 48 && y >= 0 && y <= 48 {
                    PostMessageW(GetParent(hwnd), WM_CLOSE, 0, 0);
                }
                0
            }
            _ => DefWindowProcW(hwnd, message, w, l),
        }
    }
}
