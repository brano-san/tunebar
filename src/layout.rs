use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect, PostMessageW};
use windows_core::{BSTR, Interface, w};

pub const BASE_W: f32 = 240.0;
pub const CONTROLS_W: f32 = 104.0;
pub const BASE_H: f32 = 40.0;
pub const SCALE: f32 = 0.9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Placement {
    pub taskbar: isize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub dpi: u32,
}

pub fn spawn(notify: isize, msg: u32, out: Arc<Mutex<Option<Placement>>>, wide: Arc<AtomicBool>) -> Sender<()> {
    let (tx, rx) = mpsc::channel::<()>();
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut probe = Prober::new();
        loop {
            let p = probe.compute(wide.load(Ordering::Relaxed));
            *out.lock().unwrap() = p;
            unsafe {
                let _ = PostMessageW(Some(HWND(notify as _)), msg, WPARAM(0), LPARAM(0));
            }
            match rx.recv_timeout(Duration::from_millis(1500)) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    tx
}

struct Probe {
    id: &'static str,
    el: Option<IUIAutomationElement>,
    next_find: Instant,
    retry: Duration,
}

impl Probe {
    fn new(id: &'static str, retry: Duration) -> Self {
        Self { id, el: None, next_find: Instant::now(), retry }
    }

    fn reset(&mut self) {
        self.el = None;
        self.next_find = Instant::now();
    }

    fn rect(&mut self, uia: &IUIAutomation, root: &IUIAutomationElement) -> Option<RECT> {
        if self.el.is_none() {
            if Instant::now() < self.next_find {
                return None;
            }
            self.el = find(uia, root, self.id);
            if self.el.is_none() {
                self.next_find = Instant::now() + self.retry;
                return None;
            }
        }
        match unsafe { self.el.as_ref()?.CurrentBoundingRectangle() } {
            Ok(r) if r.right > r.left && r.bottom > r.top => Some(r),
            _ => {
                self.reset();
                None
            }
        }
    }
}

fn find(uia: &IUIAutomation, root: &IUIAutomationElement, id: &str) -> Option<IUIAutomationElement> {
    unsafe {
        let mut v = VARIANT::default();
        (*v.Anonymous.Anonymous).vt = VT_BSTR;
        (*v.Anonymous.Anonymous).Anonymous.bstrVal = std::mem::ManuallyDrop::new(BSTR::from(id));
        let cond = uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &v);
        let _ = VariantClear(&mut v);
        root.FindFirst(TreeScope_Descendants, &cond.ok()?).ok()
    }
}

struct Prober {
    uia: Option<IUIAutomation>,
    taskbar: isize,
    root: Option<IUIAutomationElement>,
    frame: Probe,
    widgets: Probe,
}

impl Prober {
    fn new() -> Self {
        let uia: Option<IUIAutomation> = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };
        if let Some(u2) = uia.as_ref().and_then(|u| u.cast::<IUIAutomation2>().ok()) {
            unsafe {
                let _ = u2.SetConnectionTimeout(1000);
                let _ = u2.SetTransactionTimeout(1000);
            }
        }
        Self {
            uia,
            taskbar: 0,
            root: None,
            frame: Probe::new("TaskbarFrame", Duration::from_secs(5)),
            widgets: Probe::new("WidgetsButton", Duration::from_secs(20)),
        }
    }

    fn compute(&mut self, wide: bool) -> Option<Placement> {
        let tb = unsafe { FindWindowW(w!("Shell_TrayWnd"), None).ok()? };
        if tb.0 as isize != self.taskbar {
            self.taskbar = tb.0 as isize;
            self.root = None;
            self.frame.reset();
            self.widgets.reset();
        }
        if self.root.is_none() {
            self.root = self.uia.as_ref().and_then(|u| unsafe { u.ElementFromHandle(tb).ok() });
        }

        let dpi = unsafe { GetDpiForWindow(tb) };
        if dpi == 0 {
            return None;
        }
        let scale = dpi as f32 / 96.0;

        let (frame, widgets) = match (self.uia.clone(), self.root.clone()) {
            (Some(u), Some(r)) => (self.frame.rect(&u, &r), self.widgets.rect(&u, &r)),
            _ => (None, None),
        };
        let tbr = match frame {
            Some(r) => r,
            None => {
                let mut r = RECT::default();
                unsafe { GetWindowRect(tb, &mut r).ok()? };
                r
            }
        };

        let logical = BASE_W + if wide { CONTROLS_W } else { 0.0 };
        let w = (logical * scale * SCALE) as i32;
        let h = (BASE_H * scale) as i32;
        let tb_h = tbr.bottom - tbr.top;

        let mut primary = 20;
        if let Some(b) = widgets {
            if (b.right as f32) < (tbr.left + tbr.right) as f32 / 2.0 {
                primary = b.right - tbr.left + 2;
            }
        }
        let cross = (tb_h - h) / 2;
        let mut pt = POINT { x: tbr.left + primary, y: tbr.top + cross };
        unsafe {
            let _ = ScreenToClient(tb, &mut pt);
        }
        Some(Placement { taskbar: tb.0 as isize, x: pt.x, y: pt.y, w, h, dpi })
    }
}
