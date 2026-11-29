#![windows_subsystem = "windows"]

mod activate;
mod layout;
mod media;
mod render;

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCSTR, PCWSTR, w};

use layout::Placement;
use media::{Cmd, Shared, Track};
use render::{Renderer, Theme, View};

const WM_MEDIA: u32 = WM_APP + 1;
const WM_LAYOUT: u32 = WM_APP + 2;
const WM_MENU: u32 = WM_APP + 3;
const ANIM_TIMER: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const ENTER_MS: f32 = 300.0;
const HOVER_MS: f32 = 200.0;

const WIDGET_CLASS: PCWSTR = w!("tunebar.widget");
const HOST_CLASS: PCWSTR = w!("tunebar.host");

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct Hover {
    from: f32,
    to: f32,
    start: Instant,
}

struct App {
    host: HWND,
    widget: HWND,
    renderer: Renderer,
    theme: Theme,
    media_tx: Sender<Cmd>,
    layout_tx: Sender<()>,
    media: Arc<Mutex<Shared>>,
    placement_in: Arc<Mutex<Option<Placement>>>,
    wide: Arc<AtomicBool>,
    cover_px: Arc<AtomicU32>,
    place: Option<Placement>,
    track: Option<Track>,
    enter: Option<Instant>,
    hover: Hover,
    inside: bool,
    hot: Option<usize>,
    pressed: Option<usize>,
    down: bool,
    timer: bool,
}

fn main() {
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\tunebar.single"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        allow_dark_menus();

        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: hinst,
            lpszClassName: HOST_CLASS,
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(widget_proc),
            hInstance: hinst,
            hCursor: cursor,
            lpszClassName: WIDGET_CLASS,
            ..Default::default()
        });
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));

        let Ok(host) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            HOST_CLASS,
            w!("tunebar"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };

        let Ok(renderer) = Renderer::new() else { return };
        let media = Arc::new(Mutex::new(Shared::default()));
        let placement_in = Arc::new(Mutex::new(None));
        let wide = Arc::new(AtomicBool::new(false));
        let cover_px = Arc::new(AtomicU32::new(48));
        let media_tx = media::spawn(host.0 as isize, WM_MEDIA, media.clone(), cover_px.clone());
        let layout_tx = layout::spawn(host.0 as isize, WM_LAYOUT, placement_in.clone(), wide.clone());

        let app = App {
            host,
            widget: create_widget(),
            renderer,
            theme: read_theme(),
            media_tx,
            layout_tx,
            media,
            placement_in,
            wide,
            cover_px,
            place: None,
            track: None,
            enter: None,
            hover: Hover { from: 0.0, to: 0.0, start: Instant::now() },
            inside: false,
            hot: None,
            pressed: None,
            down: false,
            timer: false,
        };
        APP.with_borrow_mut(|a| *a = Some(app));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut b = cell.try_borrow_mut().ok()?;
        b.as_mut().map(f)
    })
}

unsafe fn allow_dark_menus() {
    unsafe {
        let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            f(1);
        }
        if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
            let f: unsafe extern "system" fn() = std::mem::transmute(f);
            f();
        }
    }
}

fn create_widget() -> HWND {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            WIDGET_CLASS,
            w!("tunebar"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default()
    }
}

fn read_theme() -> Theme {
    let mut light = 0u32;
    let mut size = 4u32;
    let dark = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut light as *mut u32 as _),
            Some(&mut size),
        )
        .is_err()
            || light == 0
    };
    let kind = if dark { UIColorType::AccentLight2 } else { UIColorType::AccentDark1 };
    let accent = UISettings::new()
        .and_then(|s| s.GetColorValue(kind))
        .map(|c| D2D1_COLOR_F { r: c.R as f32 / 255.0, g: c.G as f32 / 255.0, b: c.B as f32 / 255.0, a: 1.0 })
        .unwrap_or(D2D1_COLOR_F { r: 0.6, g: 0.8, b: 1.0, a: 1.0 });
    Theme { dark, accent }
}

fn ease_out_quad(t: f32) -> f32 {
    1.0 - (1.0 - t) * (1.0 - t)
}

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

impl App {
    fn enter_progress(&mut self) -> (f32, bool) {
        match self.enter {
            Some(s) => {
                let t = s.elapsed().as_secs_f32() * 1000.0 / ENTER_MS;
                if t >= 1.0 {
                    self.enter = None;
                    (1.0, false)
                } else {
                    (ease_out_quad(t), true)
                }
            }
            None => (1.0, false),
        }
    }

    fn hover_value(&self) -> (f32, bool) {
        let t = self.hover.start.elapsed().as_secs_f32() * 1000.0 / HOVER_MS;
        if t >= 1.0 {
            return (self.hover.to, false);
        }
        let e = if self.hover.to > self.hover.from { ease_out_cubic(t) } else { ease_in_out_cubic(t) };
        (self.hover.from + (self.hover.to - self.hover.from) * e, true)
    }

    fn set_hover(&mut self, to: f32) {
        let (cur, _) = self.hover_value();
        self.hover = Hover { from: cur, to, start: Instant::now() };
    }

    fn render(&mut self) {
        let Some(p) = self.place else { return };
        if self.widget.is_invalid() {
            return;
        }
        let (enter, a1) = self.enter_progress();
        let (hover, a2) = self.hover_value();
        let view = View {
            track: self.track.as_ref(),
            hover,
            border: self.inside && self.track.is_some(),
            hot: self.hot,
            pressed: self.pressed,
            enter,
            theme: &self.theme,
        };
        let _ = self.renderer.paint(self.widget, p.w, p.h, p.dpi, &view);
        let animating = a1 || a2;
        unsafe {
            if animating && !self.timer {
                SetTimer(Some(self.widget), ANIM_TIMER, 15, None);
                self.timer = true;
            } else if !animating && self.timer {
                let _ = KillTimer(Some(self.widget), ANIM_TIMER);
                self.timer = false;
            }
        }
    }

    fn on_media(&mut self) {
        let track = self.media.lock().unwrap().track.clone();
        let changed = match (&self.track, &track) {
            (Some(a), Some(b)) => a.title != b.title || a.artist != b.artist,
            (None, Some(_)) => true,
            _ => false,
        };
        if changed {
            self.enter = Some(Instant::now());
        }
        let wide = track.is_some();
        if self.wide.swap(wide, Ordering::Relaxed) != wide {
            let _ = self.layout_tx.send(());
        }
        if track.is_none() {
            self.hover = Hover { from: 0.0, to: 0.0, start: Instant::now() };
        } else if self.inside && self.hover.to == 0.0 {
            self.set_hover(1.0);
        }
        self.track = track;
        self.render();
        if !self.widget.is_invalid() && self.place.is_some() {
            let cmd = if self.track.is_some() { SW_SHOWNA } else { SW_HIDE };
            unsafe {
                let _ = ShowWindow(self.widget, cmd);
            }
        }
    }

    fn on_layout(&mut self) {
        let next = *self.placement_in.lock().unwrap();
        unsafe {
            let Some(p) = next else {
                if !self.widget.is_invalid() {
                    let _ = ShowWindow(self.widget, SW_HIDE);
                }
                self.place = None;
                return;
            };
            if self.widget.is_invalid() || !IsWindow(Some(self.widget)).as_bool() {
                self.widget = create_widget();
                self.place = None;
            }
            if self.widget.is_invalid() {
                return;
            }
            let tb = HWND(p.taskbar as _);
            if GetParent(self.widget).unwrap_or_default() != tb {
                let style = GetWindowLongW(self.widget, GWL_STYLE) as u32;
                SetWindowLongW(self.widget, GWL_STYLE, ((style & !WS_POPUP.0) | WS_CHILD.0) as i32);
                let _ = SetParent(self.widget, Some(tb));
                self.place = None;
            }
            let _ = SetWindowPos(
                self.widget,
                Some(HWND_TOP),
                p.x,
                p.y,
                p.w,
                p.h,
                SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS | if self.track.is_some() { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW },
            );
            let px = (36.0 * layout::SCALE * p.dpi as f32 / 96.0).round() as u32;
            if self.cover_px.swap(px, Ordering::Relaxed) != px {
                let _ = self.media_tx.send(Cmd::Refresh(true));
            }
            let repaint = self.place.is_none_or(|old| old.w != p.w || old.h != p.h || old.dpi != p.dpi);
            self.place = Some(p);
            if repaint {
                self.render();
            }
        }
    }

    fn recreate(&mut self) {
        unsafe {
            if !self.widget.is_invalid() {
                let _ = DestroyWindow(self.widget);
            }
        }
        self.widget = create_widget();
        self.place = None;
        self.timer = false;
        let _ = self.layout_tx.send(());
    }

    fn controls_hit(&self, x: i32, y: i32) -> Option<usize> {
        let p = self.place?;
        let t = self.track.as_ref()?;
        render::button_at(p.h, p.dpi, x, y).filter(|&i| t.can[i])
    }

    fn on_move(&mut self, x: i32, y: i32) {
        if !self.inside {
            self.inside = true;
            unsafe {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.widget,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            if self.track.is_some() {
                self.set_hover(1.0);
            }
            self.hot = self.controls_hit(x, y);
            self.render();
            return;
        }
        let hot = self.controls_hit(x, y);
        if hot != self.hot {
            self.hot = hot;
            self.render();
        }
    }

    fn on_leave(&mut self) {
        self.inside = false;
        self.hot = None;
        if self.track.is_some() {
            self.set_hover(0.0);
        }
        self.render();
    }

    fn on_down(&mut self, x: i32, y: i32) {
        unsafe {
            SetCapture(self.widget);
        }
        self.down = true;
        self.pressed = self.controls_hit(x, y);
        self.render();
    }

    fn on_up(&mut self, x: i32, y: i32) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let was_down = std::mem::take(&mut self.down);
        let pressed = self.pressed.take();
        let inside = self.place.is_some_and(|p| x >= 0 && y >= 0 && x < p.w && y < p.h);
        match pressed {
            Some(i) => {
                if self.controls_hit(x, y) == Some(i) {
                    let _ = self.media_tx.send(match i {
                        0 => Cmd::Prev,
                        1 => Cmd::Toggle,
                        _ => Cmd::Next,
                    });
                }
            }
            None if was_down && inside => self.open_player(),
            None => {}
        }
        self.render();
    }

    fn open_player(&self) {
        if let Some(t) = &self.track {
            let (id, title) = (t.app_id.clone(), t.title.clone());
            std::thread::spawn(move || activate::activate(&id, &title));
        }
    }
}

fn show_menu(host: HWND) {
    let Some((sessions, pinned, has_track)) = with_app(|a| {
        let sh = a.media.lock().unwrap();
        let s: Vec<(String, String)> = sh.sessions.iter().map(|e| (e.id.clone(), e.label.clone())).collect();
        (s, sh.pinned.clone(), sh.track.is_some())
    }) else {
        return;
    };
    unsafe {
        let (Ok(menu), Ok(sub)) = (CreatePopupMenu(), CreatePopupMenu()) else { return };
        let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(sub, MF_STRING | check(pinned.is_none()), 100, w!("Автоматически"));
        if !sessions.is_empty() {
            let _ = AppendMenuW(sub, MF_SEPARATOR, 0, None);
        }
        for (i, (id, label)) in sessions.iter().enumerate() {
            let text = HSTRING::from(label.as_str());
            let _ = AppendMenuW(sub, MF_STRING | check(pinned.as_deref() == Some(id.as_str())), 101 + i, &text);
        }
        let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, w!("Переключить сессию"));
        let _ = AppendMenuW(menu, MF_STRING | if has_track { MF_ENABLED } else { MF_GRAYED }, 1, w!("Открыть плеер"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Выход"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(host);
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN).0,
            pt.x,
            pt.y,
            host,
            None,
        )
        .0 as usize;
        let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        match cmd {
            1 => {
                with_app(|a| a.open_player());
            }
            2 => {
                with_app(|a| {
                    if !a.widget.is_invalid() {
                        let _ = DestroyWindow(a.widget);
                    }
                });
                std::process::exit(0);
            }
            100 => {
                with_app(|a| a.media_tx.send(Cmd::Pin(None)));
            }
            n if n > 100 && n - 101 < sessions.len() => {
                let id = sessions[n - 101].0.clone();
                with_app(|a| a.media_tx.send(Cmd::Pin(Some(id))));
            }
            _ => {}
        }
    }
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MEDIA => {
                with_app(|a| a.on_media());
                LRESULT(0)
            }
            WM_LAYOUT => {
                with_app(|a| a.on_layout());
                LRESULT(0)
            }
            WM_MENU => {
                show_menu(hwnd);
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                let p = PCWSTR(lp.0 as *const u16);
                if !p.is_null() && p.to_string().is_ok_and(|s| s == "ImmersiveColorSet") {
                    with_app(|a| {
                        a.theme = read_theme();
                        a.render();
                    });
                }
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                with_app(|a| a.layout_tx.send(()));
                LRESULT(0)
            }
            m if m != 0 && m == TASKBAR_CREATED.get() => {
                with_app(|a| a.recreate());
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

unsafe extern "system" fn widget_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_GETOBJECT | WM_SHOWWINDOW | WM_WINDOWPOSCHANGING | WM_NCCALCSIZE | WM_IME_SETCONTEXT | WM_IME_NOTIFY => {
                return LRESULT(0);
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => return LRESULT(1),
            _ => {}
        }
        let handled = match msg {
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                with_app(|a| a.on_move(x, y))
            }
            WM_MOUSELEAVE => with_app(|a| a.on_leave()),
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_xy(lp);
                with_app(|a| a.on_down(x, y))
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                with_app(|a| a.on_up(x, y))
            }
            WM_RBUTTONUP => {
                with_app(|a| {
                    let _ = PostMessageW(Some(a.host), WM_MENU, WPARAM(0), LPARAM(0));
                })
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
                let key = if delta > 0 { VK_VOLUME_UP } else { VK_VOLUME_DOWN };
                for _ in 0..(delta.abs() / 120).max(1) {
                    keybd_event(key.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
                    keybd_event(key.0 as u8, 0, KEYEVENTF_KEYUP, 0);
                }
                Some(())
            }
            WM_TIMER if wp.0 == ANIM_TIMER => with_app(|a| a.render()),
            WM_DPICHANGED_AFTERPARENT => with_app(|a| {
                let _ = a.layout_tx.send(());
            }),
            WM_DESTROY => with_app(|a| {
                if a.widget == hwnd {
                    a.widget = HWND::default();
                    a.place = None;
                    a.timer = false;
                    let _ = a.layout_tx.send(());
                }
            }),
            _ => None,
        };
        match (msg, handled) {
            (WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_MOUSEWHEEL | WM_TIMER, Some(())) => {
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
