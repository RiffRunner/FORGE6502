//! The only Win32 bridge for Studio. The message loop owns the editor and
//! every GDI object on one thread. No Rust references cross the window proc.
//! Reentrant messages from EDIT only enqueue changes for the outer loop.
//! All input buffers passed to the OS are zero-terminated UTF-16. Buffers
//! borrowed by synchronous Win32 calls remain live until those calls return.
use super::*;
mod folder;
use std::ffi::OsString;
use std::{
    mem::size_of,
    os::windows::ffi::OsStringExt,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{Console::*, LibraryLoader::GetModuleHandleW},
    UI::{
        Controls::{Dialogs::*, *},
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};
const CHANGED: u32 = WM_APP + 2;
const LAYOUT: u32 = WM_APP + 3;
const CLOSE: u32 = WM_APP + 4;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn rgb(c: u32) -> u32 {
    (c & 0xff00) | ((c >> 16) & 255) | ((c & 255) << 16)
}
fn error() -> Box<dyn std::error::Error> {
    std::io::Error::last_os_error().into()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Box2 {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
pub const fn rect(x: i32, y: i32, w: i32, h: i32) -> Box2 {
    Box2 { x, y, w, h }
}
impl Box2 {
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn inset(self, n: i32) -> Self {
        rect(self.x + n, self.y + n, self.w - 2 * n, self.h - 2 * n)
    }
}
pub enum Event {
    Paint,
    Resize,
    Close,
    Changed,
    Timer,
    Click(i32, i32, bool),
    Move(i32, i32),
    Release,
    Key(u32, bool, bool),
    Wheel(i32),
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Windows supplies these handles and message-specific pointer
    // arguments. No caller-owned data is installed in window user data.
    unsafe {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_CLOSE => {
                PostMessageW(hwnd, CLOSE, 0, 0);
                return 0;
            }
            WM_COMMAND if (w >> 16) as u32 == EN_CHANGE => {
                PostMessageW(hwnd, CHANGED, 0, 0);
                return 0;
            }
            WM_SIZE => {
                PostMessageW(hwnd, LAYOUT, 0, 0);
                return 0;
            }
            WM_GETMINMAXINFO if l != 0 => {
                let m = &mut *(l as *mut MINMAXINFO);
                m.ptMinTrackSize.x = 900;
                m.ptMinTrackSize.y = 620;
                return 0;
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let dc = w as HDC;
                SetBkColor(dc, rgb(EDITOR));
                SetTextColor(dc, rgb(CODE));
                SetDCBrushColor(dc, rgb(EDITOR));
                return GetStockObject(DC_BRUSH) as LRESULT;
            }
            _ => (),
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

#[derive(Clone, Copy)]
pub enum Font {
    Small,
    Body,
    Bold,
    Title,
    Headline,
    Mono,
    Label,
    Editor,
}
pub struct Window {
    handle: HWND,
    editor: HWND,
    fonts: [HFONT; 8],
    pub w: i32,
    pub h: i32,
    pub edit_area: Box2,
    scale: i32,
    pub line_height: i32,
    pub zoom: i32,
    pub edit_visible: bool,
}
impl Window {
    pub fn new(visible: bool) -> R<Self> {
        // SAFETY: static class procedure, process module handle, null parent.
        // The editor is a child and is destroyed with the root window.
        unsafe {
            if visible {
                let mut ids = [0; 2];
                if GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
                    FreeConsole();
                }
            }
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = GetModuleHandleW(null());
            let name = wide("Forge6502StudioWindow");
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                lpszClassName: name.as_ptr(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                ..Default::default()
            };
            RegisterClassW(&class);
            let mut work = RECT::default();
            if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) == 0 {
                work.right = GetSystemMetrics(SM_CXSCREEN);
                work.bottom = GetSystemMetrics(SM_CYSCREEN)
            }
            let (aw, ah) = (work.right - work.left, work.bottom - work.top);
            let dpi = if visible {
                (GetDpiForSystem() as i32).clamp(96, 240)
            } else {
                96
            };
            let (mut w, mut h) = (1260 * dpi / 96, 818 * dpi / 96);
            if visible {
                w = w.min(aw - 32);
                h = h.min(ah - 36);
            }
            let handle = CreateWindowExW(
                0,
                name.as_ptr(),
                wide("FORGE6502 Studio").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                work.left + (aw - w) / 2,
                work.top + (ah - h) / 2,
                w,
                h,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if handle.is_null() {
                return Err(error());
            }
            let editor = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                null(),
                WS_CHILD
                    | WS_VSCROLL
                    | WS_HSCROLL
                    | WS_TABSTOP
                    | (ES_MULTILINE
                        | ES_AUTOVSCROLL
                        | ES_AUTOHSCROLL
                        | ES_NOHIDESEL
                        | ES_WANTRETURN) as u32,
                0,
                0,
                0,
                0,
                handle,
                null_mut(),
                instance,
                null(),
            );
            if editor.is_null() {
                let e = error();
                DestroyWindow(handle);
                return Err(e);
            }
            SendMessageW(editor, EM_SETLIMITTEXT, 2 << 20, 0);
            let mut win = Self {
                handle,
                editor,
                fonts: [null_mut(); 8],
                w: 0,
                h: 0,
                edit_area: Box2::default(),
                scale: 0,
                line_height: 19,
                zoom: 0,
                edit_visible: false,
            };
            win.resize();
            if visible {
                SetTimer(handle, 1, 75, None);
                ShowWindow(handle, SW_SHOW);
            }
            Ok(win)
        }
    }
    pub fn resize(&mut self) {
        // SAFETY: the owned top-level handle is live until Drop.
        unsafe {
            let mut r = RECT::default();
            GetClientRect(self.handle, &mut r);
            if r.right <= 0 || r.bottom <= 0 {
                return;
            }
            let scale = (GetDpiForWindow(self.handle) as i32)
                .clamp(96, 240)
                .min(r.right * 96 / 928)
                .min(r.bottom * 96 / 620)
                .max(65);
            self.w = r.right * 96 / scale;
            self.h = r.bottom * 96 / scale;
            if scale != self.scale {
                self.scale = scale;
                self.set_fonts();
                self.edit_area = Box2::default();
            }
        }
    }
    pub fn change_zoom(&mut self, step: i32) {
        self.zoom = (self.zoom + step).clamp(-3, 10);
        self.set_fonts();
    }
    fn set_fonts(&mut self) {
        let mut old = self.fonts;
        // SAFETY: all fonts created here remain alive while selected. The
        // editor receives the replacement before the previous font is freed.
        unsafe {
            for (k, (height, weight, name)) in [
                (13, 400, "Segoe UI"),
                (15, 400, "Segoe UI"),
                (15, 600, "Segoe UI"),
                (21, 600, "Segoe UI"),
                (34, 700, "Segoe UI"),
                (14, 400, "Consolas"),
                (13, 700, "Consolas"),
                (16 + self.zoom, 400, "Consolas"),
            ]
            .iter()
            .enumerate()
            {
                let f = CreateFontW(
                    -self.px(*height),
                    0,
                    0,
                    0,
                    *weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.into(),
                    0,
                    0,
                    CLEARTYPE_QUALITY.into(),
                    0,
                    wide(name).as_ptr(),
                );
                if !f.is_null() {
                    self.fonts[k] = f;
                } else {
                    old[k] = null_mut();
                }
            }
            let font = self.fonts[Font::Editor as usize];
            SendMessageW(self.editor, WM_SETFONT, font as usize, 1);
            let tabs = 16i32;
            SendMessageW(self.editor, EM_SETTABSTOPS, 1, &tabs as *const _ as isize);
            SendMessageW(
                self.editor,
                EM_SETMARGINS,
                (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize,
                0x000a000a,
            );
            let dc = GetDC(self.editor);
            let prev = SelectObject(dc, font);
            let mut metric = TEXTMETRICW::default();
            if GetTextMetricsW(dc, &mut metric) != 0 {
                self.line_height = metric.tmHeight;
            }
            SelectObject(dc, prev);
            ReleaseDC(self.editor, dc);
            for f in old {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
        }
    }
    fn px(&self, n: i32) -> i32 {
        (n * self.scale + 48) / 96
    }
    pub fn units(&self, n: i32) -> i32 {
        (n * 96 + self.scale / 2) / self.scale
    }
    fn physical(&self, b: Box2) -> RECT {
        RECT {
            left: self.px(b.x),
            top: self.px(b.y),
            right: self.px(b.x + b.w),
            bottom: self.px(b.y + b.h),
        }
    }
    pub fn set_caption(&self, text: &str) {
        // SAFETY: synchronous copy of the terminated string.
        unsafe {
            SetWindowTextW(self.handle, wide(text).as_ptr());
        }
    }
    pub fn redraw(&self) {
        // SAFETY: request a full redraw of the live root.
        unsafe {
            InvalidateRect(self.handle, null(), 0);
        }
    }
    pub fn edit(&mut self, b: Box2, visible: bool) {
        // SAFETY: the editor belongs to this window on the current thread.
        unsafe {
            if b != self.edit_area {
                let p = self.physical(b);
                MoveWindow(
                    self.editor,
                    p.left,
                    p.top,
                    p.right - p.left,
                    p.bottom - p.top,
                    1,
                );
                self.edit_area = b;
            }
            if visible != self.edit_visible {
                self.edit_visible = visible;
                ShowWindow(self.editor, if visible { SW_SHOW } else { SW_HIDE });
                self.focus();
            }
        }
    }
    pub fn focus(&self) {
        // SAFETY: both handles remain live.
        unsafe {
            SetFocus(if self.edit_visible {
                self.editor
            } else {
                self.handle
            });
        }
    }
    pub fn text(&self) -> String {
        // SAFETY: querying our same-thread EDIT. The allocated length includes the terminating NUL.
        unsafe {
            let mut v = vec![0; GetWindowTextLengthW(self.editor).max(0) as usize + 1];
            let len = GetWindowTextW(self.editor, v.as_mut_ptr(), v.len() as i32);
            String::from_utf16_lossy(&v[..len.max(0) as usize])
        }
    }
    pub fn load(&self, page: &Page) -> R<()> {
        let text = wide(&page.text.replace('\n', "\r\n"));
        // SAFETY: EDIT makes its own copy before SetWindowTextW returns.
        unsafe {
            SendMessageW(self.editor, EM_SETREADONLY, 0, 0);
            if SetWindowTextW(self.editor, text.as_ptr()) == 0 {
                return Err(error());
            }
            SendMessageW(
                self.editor,
                EM_SETREADONLY,
                usize::from(page.tab == Tab::Guide),
                0,
            );
            SendMessageW(self.editor, EM_SETMODIFY, 0, 0);
            SendMessageW(self.editor, EM_EMPTYUNDOBUFFER, 0, 0);
            self.select(page.selection);
            let delta = page.top as isize - self.first_line() as isize;
            SendMessageW(self.editor, EM_LINESCROLL, 0, delta);
        }
        Ok(())
    }
    pub fn modified(&self) -> bool {
        // SAFETY: synchronous integer-only message.
        unsafe { SendMessageW(self.editor, EM_GETMODIFY, 0, 0) != 0 }
    }
    pub fn clean(&self) {
        // SAFETY: synchronous integer-only message.
        unsafe {
            SendMessageW(self.editor, EM_SETMODIFY, 0, 0);
        }
    }
    pub fn insert(&self, s: &str) {
        // SAFETY: the string lives for the entire synchronous message.
        unsafe {
            SendMessageW(self.editor, EM_REPLACESEL, 1, wide(s).as_ptr() as isize);
        }
    }
    pub fn selection(&self) -> (u32, u32) {
        let mut a = 0u32;
        let mut b = 0u32;
        // SAFETY: same-thread EDIT synchronously initializes the two DWORDs.
        unsafe {
            SendMessageW(
                self.editor,
                EM_GETSEL,
                &mut a as *mut _ as usize,
                &mut b as *mut _ as isize,
            );
        }
        (a, b)
    }
    pub fn select(&self, (a, b): (u32, u32)) {
        // SAFETY: EDIT clamps offsets to its text length.
        unsafe {
            SendMessageW(self.editor, EM_SETSEL, a as usize, b as isize);
        }
    }
    pub fn select_line(&self, line: u32) {
        // SAFETY: numeric indices are checked by the control.
        unsafe {
            let start = SendMessageW(
                self.editor,
                EM_LINEINDEX,
                line.saturating_sub(1) as usize,
                0,
            );
            if start < 0 {
                return;
            }
            let len = SendMessageW(self.editor, EM_LINELENGTH, start as usize, 0);
            self.select((start as u32, (start + len) as u32));
            SendMessageW(self.editor, EM_SCROLLCARET, 0, 0);
        }
    }
    pub fn first_line(&self) -> usize {
        // SAFETY: synchronous query on a live control.
        unsafe { SendMessageW(self.editor, EM_GETFIRSTVISIBLELINE, 0, 0) as usize }
    }
    pub fn count(&self) -> usize {
        // SAFETY: synchronous query on a live control.
        unsafe { SendMessageW(self.editor, EM_GETLINECOUNT, 0, 0) as usize }
    }
    pub fn caret(&self) -> (usize, usize) {
        let at = self.selection().1 as usize;
        // SAFETY: these messages only pass indices to EDIT.
        unsafe {
            let line = SendMessageW(self.editor, EM_LINEFROMCHAR, at, 0).max(0) as usize;
            let start = SendMessageW(self.editor, EM_LINEINDEX, line, 0) as usize;
            (line + 1, at.saturating_sub(start) + 1)
        }
    }
    pub fn capture(&self, begin: bool) {
        // SAFETY: only capture while editing the pixel grid.
        unsafe {
            if begin {
                SetCapture(self.handle);
            } else {
                ReleaseCapture();
            }
        }
    }
    pub fn pointer(&self, hand: bool) {
        // SAFETY: stock cursors are borrowed from the system.
        unsafe {
            SetCursor(LoadCursorW(
                null_mut(),
                if hand { IDC_HAND } else { IDC_ARROW },
            ));
        }
    }
    pub fn confirm(&self, msg: &str) -> Option<bool> {
        // SAFETY: modal owned dialog, no references passed to its event loop.
        match unsafe {
            MessageBoxW(
                self.handle,
                wide(msg).as_ptr(),
                wide("FORGE6502 Studio").as_ptr(),
                MB_YESNOCANCEL | MB_ICONQUESTION,
            )
        } {
            IDYES => Some(true),
            IDNO => Some(false),
            _ => None,
        }
    }
    pub fn notify(&self, msg: &str) {
        // SAFETY: dialog owns no user memory after returning.
        unsafe {
            MessageBoxW(
                self.handle,
                wide(msg).as_ptr(),
                wide("FORGE6502 Studio").as_ptr(),
                MB_OK | MB_ICONWARNING,
            );
        }
    }
    pub fn file(&self, new: Option<&str>) -> R<Option<PathBuf>> {
        let mut path = vec![0u16; 32768];
        let title = wide(if new.is_some() {
            "Create game  /  Give your new project folder a name"
        } else {
            "Open an AXIOM project"
        });
        let filter = wide(if new.is_some() {
            "New project folder\0*.*\0"
        } else {
            "AXIOM project\0*.ax;Forge.toml;*.asm\0All files\0*.*\0"
        });
        if let Some(s) = new {
            let name = wide(s);
            path[..name.len()].copy_from_slice(&name)
        }
        let mut o = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: self.handle,
            lpstrTitle: title.as_ptr(),
            lpstrFilter: filter.as_ptr(),
            lpstrFile: path.as_mut_ptr(),
            nMaxFile: path.len() as u32,
            Flags: OFN_EXPLORER
                | OFN_NOCHANGEDIR
                | OFN_PATHMUSTEXIST
                | OFN_HIDEREADONLY
                | OFN_DONTADDTORECENT
                | if new.is_some() {
                    OFN_NOTESTFILECREATE
                } else {
                    OFN_FILEMUSTEXIST
                },
            ..Default::default()
        };
        // SAFETY: both dialog variants operate on the same live, bounded buffer.
        unsafe {
            let ok = if new.is_some() {
                GetSaveFileNameW(&mut o)
            } else {
                GetOpenFileNameW(&mut o)
            };
            if ok == 0 {
                let why = CommDlgExtendedError();
                if why != 0 {
                    return Err(format!("Windows file dialog failed ({why})").into());
                }
                return Ok(None);
            }
        }
        let n = path
            .iter()
            .position(|n| *n == 0)
            .ok_or("invalid Windows path")?;
        Ok(Some(OsString::from_wide(&path[..n]).into()))
    }
    pub fn menu(
        &self,
        choices: &[(usize, String)],
        highlight: usize,
        x: i32,
        y: i32,
    ) -> Option<usize> {
        // SAFETY: no callbacks own a pointer to the menu or its labels.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            for (idx, label) in choices {
                let f = if highlight == *idx { MF_CHECKED } else { 0 };
                AppendMenuW(
                    menu,
                    MF_STRING | f,
                    idx + 1,
                    wide(&label.replace('&', "&&")).as_ptr(),
                );
            }
            let mut pt = POINT {
                x: self.px(x),
                y: self.px(y),
            };
            ClientToScreen(self.handle, &mut pt);
            let result = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                self.handle,
                null(),
            );
            DestroyMenu(menu);
            (result as usize).checked_sub(1)
        }
    }
    pub fn next(&self) -> Option<Event> {
        // SAFETY: DispatchMessageW only receives initialized messages from
        // GetMessageW on this thread. Window pointers never leave this loop.
        unsafe {
            loop {
                let mut msg = MSG::default();
                if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                    return None;
                }
                let root = msg.hwnd == self.handle;
                let (x, y) = (
                    self.units(msg.lParam as i16 as i32),
                    self.units((msg.lParam >> 16) as i16 as i32),
                );
                match msg.message {
                    CHANGED if root => return Some(Event::Changed),
                    CLOSE if root => return Some(Event::Close),
                    LAYOUT if root => return Some(Event::Resize),
                    WM_PAINT if root => return Some(Event::Paint),
                    WM_TIMER if root => return Some(Event::Timer),
                    WM_RBUTTONDOWN | WM_LBUTTONDOWN if root => {
                        return Some(Event::Click(x, y, msg.message == WM_RBUTTONDOWN));
                    }
                    WM_RBUTTONUP | WM_LBUTTONUP if root => return Some(Event::Release),
                    WM_MOUSEMOVE if root => return Some(Event::Move(x, y)),
                    WM_MOUSEWHEEL if root => {
                        return Some(Event::Wheel((msg.wParam >> 16) as i16 as i32));
                    }
                    WM_KEYDOWN => {
                        let key = msg.wParam as u32;
                        let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                        let shift = GetKeyState(VK_SHIFT as i32) < 0;
                        if root
                            || matches!(key, 9 | 112 | 116 | 117 | 118)
                            || ctrl
                                && matches!(
                                    key,
                                    49..=53
                                        | 65
                                        | 66
                                        | 78
                                        | 79
                                        | 82
                                        | 83
                                        | 84
                                        | 187
                                        | 189
                                        | 107
                                        | 109
                                        | 13
                                )
                        {
                            return Some(Event::Key(key, ctrl, shift));
                        }
                    }
                    _ => (),
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: our editor is destroyed before releasing its font.
        unsafe {
            DestroyWindow(self.handle);
            for f in self.fonts {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
        }
    }
}

pub struct Canvas<'a> {
    win: &'a Window,
    dc: HDC,
    bmp: HBITMAP,
    prev: HGDIOBJ,
    w: i32,
    h: i32,
    data: *mut u8,
}
impl<'a> Canvas<'a> {
    pub fn new(win: &'a Window) -> R<Self> {
        let (w, h) = (win.px(win.w + 1), win.px(win.h + 1));
        if !(1..=16384).contains(&w)
            || !(1..=16384).contains(&h)
            || i64::from(w) * i64::from(h) > 40_000_000
        {
            return Err("Window exceeds drawing surface budget".into());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: This private top-down DIB holds w*h 32-bit pixels. All
        // reads are synchronized with GDI and finish before deselection.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return Err(error());
            }
            let mut data = null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut data, null_mut(), 0);
            if bmp.is_null() {
                let e = error();
                DeleteDC(dc);
                return Err(e);
            }
            let prev = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            SetStretchBltMode(dc, COLORONCOLOR);
            Ok(Self {
                win,
                dc,
                bmp,
                prev,
                w,
                h,
                data: data.cast(),
            })
        }
    }
    pub fn fill(&self, b: Box2, c: u32) {
        if b.w <= 0 || b.h <= 0 {
            return;
        }
        // SAFETY: stock brush is borrowed, drawing is clipped to the DIB.
        unsafe {
            SetDCBrushColor(self.dc, rgb(c));
            FillRect(self.dc, &self.win.physical(b), GetStockObject(DC_BRUSH));
        }
    }
    pub fn panel(&self, b: Box2, c: u32, line: u32) {
        self.fill(b, line);
        self.fill(b.inset(1), c)
    }
    fn string(&self, b: Box2, s: &str, f: Font, c: u32, align: u32) {
        if b.w <= 0 || b.h <= 0 {
            return;
        }
        let mut r = self.win.physical(b);
        let text = wide(s);
        // SAFETY: font belongs to Window and text lives through drawing.
        unsafe {
            let old = SelectObject(self.dc, self.win.fonts[f as usize]);
            SetTextColor(self.dc, rgb(c));
            DrawTextW(
                self.dc,
                text.as_ptr(),
                -1,
                &mut r,
                align | DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS | DT_VCENTER,
            );
            SelectObject(self.dc, old);
        }
    }
    pub fn text(&self, b: Box2, s: &str, f: Font, c: u32) {
        self.string(b, s, f, c, DT_LEFT)
    }
    pub fn center(&self, b: Box2, s: &str, f: Font, c: u32) {
        self.string(b, s, f, c, DT_CENTER)
    }
    pub fn right(&self, b: Box2, s: &str, f: Font, c: u32) {
        self.string(b, s, f, c, DT_RIGHT)
    }
    pub fn image(&self, at: Box2, image: &Image) {
        if image.w <= 0 || image.h <= 0 || image.pixels.len() != image.w as usize * image.h as usize
        {
            return;
        }
        let p = self.win.physical(at);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biWidth: image.w,
                biHeight: -image.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: dimensions above match the borrowed, aligned BGRA buffer.
        unsafe {
            StretchDIBits(
                self.dc,
                p.left,
                p.top,
                p.right - p.left,
                p.bottom - p.top,
                0,
                0,
                image.w,
                image.h,
                image.pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }
    pub fn present(&self) {
        // SAFETY: matched BeginPaint/EndPaint on the window that owns this surface.
        unsafe {
            let mut p = PAINTSTRUCT::default();
            let front = BeginPaint(self.win.handle, &mut p);
            BitBlt(front, 0, 0, self.w, self.h, self.dc, 0, 0, SRCCOPY);
            EndPaint(self.win.handle, &p);
        }
    }
    pub fn capture(&self) -> R<Vec<u8>> {
        // SAFETY: print only our child control. The DIB length is checked in
        // new(). GdiFlush ends pending drawing before the immutable read.
        let pixels = unsafe {
            if self.win.edit_visible {
                let p = self.win.physical(self.win.edit_area);
                let saved = SaveDC(self.dc);
                IntersectClipRect(self.dc, p.left, p.top, p.right, p.bottom);
                SetViewportOrgEx(self.dc, p.left, p.top, null_mut());
                SendMessageW(
                    self.win.editor,
                    WM_PRINTCLIENT,
                    self.dc as usize,
                    PRF_CLIENT as isize,
                );
                RestoreDC(self.dc, saved);
            }
            GdiFlush();
            std::slice::from_raw_parts(self.data, (self.w * self.h * 4) as usize)
        };
        let mut rgb = Vec::with_capacity((self.w * self.h * 3) as usize);
        for p in pixels.chunks_exact(4) {
            rgb.extend([p[2], p[1], p[0]]);
        }
        let mut data = Vec::new();
        let mut encoder = png::Encoder::new(&mut data, self.w as u32, self.h as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&rgb)?;
        Ok(data)
    }
}
impl Drop for Canvas<'_> {
    fn drop(&mut self) {
        // SAFETY: deselect and delete in the reverse order of creation.
        unsafe {
            SelectObject(self.dc, self.prev);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}
