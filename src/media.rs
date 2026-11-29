use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::IRandomAccessStreamReference;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub enum Cmd {
    Refresh(bool),
    Sessions,
    Prev,
    Toggle,
    Next,
    Pin(Option<String>),
}

pub struct Cover {
    pub size: u32,
    pub pixels: Vec<u8>,
    pub tint: [f32; 3],
}

#[derive(Clone)]
pub struct Track {
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can: [bool; 3],
    pub cover: Option<Arc<Cover>>,
}

pub struct SessionEntry {
    pub id: String,
    pub label: String,
}

#[derive(Default)]
pub struct Shared {
    pub track: Option<Track>,
    pub sessions: Vec<SessionEntry>,
    pub pinned: Option<String>,
}

pub fn spawn(notify: isize, msg: u32, shared: Arc<Mutex<Shared>>, cover_px: Arc<AtomicU32>) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    let events = tx.clone();
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut worker = Worker::new(notify, msg, shared, cover_px, events);
        worker.run(rx);
    });
    tx
}

struct Worker {
    notify: isize,
    msg: u32,
    shared: Arc<Mutex<Shared>>,
    cover_px: Arc<AtomicU32>,
    events: Sender<Cmd>,
    wic: Option<IWICImagingFactory>,
    subs: Vec<(Session, i64, i64)>,
    pinned: Option<String>,
    last_key: (String, String, String, u32),
    last_cover: Option<Arc<Cover>>,
}

impl Worker {
    fn new(notify: isize, msg: u32, shared: Arc<Mutex<Shared>>, cover_px: Arc<AtomicU32>, events: Sender<Cmd>) -> Self {
        let wic = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() };
        Self {
            notify,
            msg,
            shared,
            cover_px,
            events,
            wic,
            subs: Vec::new(),
            pinned: None,
            last_key: Default::default(),
            last_cover: None,
        }
    }

    fn run(&mut self, rx: Receiver<Cmd>) {
        let mgr = loop {
            match Manager::RequestAsync().and_then(|op| op.join()) {
                Ok(m) => break m,
                Err(_) => thread::sleep(Duration::from_secs(3)),
            }
        };
        let tx = self.events.clone();
        let _ = mgr.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Cmd::Sessions);
            Ok(())
        }));
        let tx = self.events.clone();
        let _ = mgr.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Cmd::Refresh(true));
            Ok(())
        }));
        self.subscribe(&mgr);
        self.refresh(&mgr, true);

        while let Ok(first) = rx.recv() {
            let mut batch = vec![first];
            loop {
                match rx.recv_timeout(Duration::from_millis(60)) {
                    Ok(c) => batch.push(c),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            let mut refresh = false;
            let mut props = false;
            for cmd in batch {
                match cmd {
                    Cmd::Refresh(p) => {
                        refresh = true;
                        props |= p;
                    }
                    Cmd::Sessions => {
                        self.subscribe(&mgr);
                        refresh = true;
                        props = true;
                    }
                    Cmd::Pin(id) => {
                        self.pinned = id;
                        refresh = true;
                        props = true;
                    }
                    Cmd::Prev | Cmd::Toggle | Cmd::Next => {
                        if let Some(s) = self.active(&mgr) {
                            let _ = match cmd {
                                Cmd::Prev => s.TrySkipPreviousAsync().map(drop),
                                Cmd::Next => s.TrySkipNextAsync().map(drop),
                                _ => s.TryTogglePlayPauseAsync().map(drop),
                            };
                        }
                    }
                }
            }
            if refresh {
                self.refresh(&mgr, props);
            }
        }
    }

    fn sessions(mgr: &Manager) -> Vec<Session> {
        let Ok(list) = mgr.GetSessions() else { return Vec::new() };
        let n = list.Size().unwrap_or(0);
        (0..n).filter_map(|i| list.GetAt(i).ok()).collect()
    }

    fn subscribe(&mut self, mgr: &Manager) {
        for (s, a, b) in self.subs.drain(..) {
            let _ = s.RemoveMediaPropertiesChanged(a);
            let _ = s.RemovePlaybackInfoChanged(b);
        }
        for s in Self::sessions(mgr) {
            let tx = self.events.clone();
            let a = s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = tx.send(Cmd::Refresh(true));
                Ok(())
            }));
            let tx = self.events.clone();
            let b = s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                let _ = tx.send(Cmd::Refresh(false));
                Ok(())
            }));
            if let (Ok(a), Ok(b)) = (a, b) {
                self.subs.push((s, a, b));
            }
        }
    }

    fn active(&mut self, mgr: &Manager) -> Option<Session> {
        let all = Self::sessions(mgr);
        if all.is_empty() {
            return None;
        }
        if let Some(pin) = &self.pinned {
            if let Some(s) = all.iter().find(|s| id_of(s) == *pin) {
                return Some(s.clone());
            }
            self.pinned = None;
        }
        if let Ok(cur) = mgr.GetCurrentSession() {
            let cid = id_of(&cur);
            if let Some(s) = all.iter().find(|s| id_of(s) == cid) {
                return Some(s.clone());
            }
        }
        all.into_iter().next()
    }

    fn refresh(&mut self, mgr: &Manager, props_changed: bool) {
        let entries = Self::sessions(mgr)
            .iter()
            .map(|s| {
                let id = id_of(s);
                let title = s
                    .TryGetMediaPropertiesAsync()
                    .and_then(|op| op.join())
                    .and_then(|p| p.Title())
                    .map(|t| t.to_string())
                    .unwrap_or_default();
                let app = pretty_app(&id);
                let label = if title.is_empty() { app } else { format!("{title} — {app}") };
                SessionEntry { id, label }
            })
            .collect::<Vec<_>>();

        let track = self.active(mgr).and_then(|s| self.read(&s, props_changed));
        {
            let mut sh = self.shared.lock().unwrap();
            sh.track = track;
            sh.sessions = entries;
            sh.pinned = self.pinned.clone();
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(self.notify as _)), self.msg, WPARAM(0), LPARAM(0));
        }
    }

    fn read(&mut self, s: &Session, props_changed: bool) -> Option<Track> {
        let app_id = id_of(s);
        let props = s.TryGetMediaPropertiesAsync().and_then(|op| op.join()).ok()?;
        let title = props.Title().map(|t| t.to_string()).unwrap_or_default();
        let artist = props.Artist().map(|t| t.to_string()).unwrap_or_default();
        let info = s.GetPlaybackInfo().ok();
        let playing = info
            .as_ref()
            .and_then(|i| i.PlaybackStatus().ok())
            .is_some_and(|st| st == Status::Playing);
        let can = info
            .as_ref()
            .and_then(|i| i.Controls().ok())
            .map(|c| {
                [
                    c.IsPreviousEnabled().unwrap_or(false),
                    c.IsPlayEnabled().unwrap_or(false) || c.IsPauseEnabled().unwrap_or(false),
                    c.IsNextEnabled().unwrap_or(false),
                ]
            })
            .unwrap_or([false; 3]);

        let px = self.cover_px.load(Ordering::Relaxed).clamp(16, 512);
        let key = (app_id.clone(), title.clone(), artist.clone(), px);
        if props_changed || key != self.last_key {
            self.last_cover = props.Thumbnail().ok().and_then(|r| self.decode(&r, px)).map(Arc::new);
            self.last_key = key;
        }

        Some(Track {
            app_id,
            title: if title.is_empty() { "-".into() } else { title },
            artist,
            playing,
            can,
            cover: self.last_cover.clone(),
        })
    }

    fn decode(&self, r: &IRandomAccessStreamReference, px: u32) -> Option<Cover> {
        let wic = self.wic.as_ref()?;
        let stream = r.OpenReadAsync().and_then(|op| op.join()).ok()?;
        unsafe {
            let istream: IStream = CreateStreamOverRandomAccessStream(&stream).ok()?;
            let dec = wic.CreateDecoderFromStream(&istream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
            let frame = dec.GetFrame(0).ok()?;
            let (mut w, mut h) = (0u32, 0u32);
            frame.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let side = w.min(h);
            let rect = WICRect {
                X: ((w - side) / 2) as i32,
                Y: ((h - side) / 2) as i32,
                Width: side as i32,
                Height: side as i32,
            };
            let clip = wic.CreateBitmapClipper().ok()?;
            clip.Initialize(&frame, &rect).ok()?;
            let scaler = wic.CreateBitmapScaler().ok()?;
            scaler.Initialize(&clip, px, px, WICBitmapInterpolationModeHighQualityCubic).ok()?;
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
                .ok()?;
            let mut pixels = vec![0u8; (px * px * 4) as usize];
            conv.CopyPixels(std::ptr::null(), px * 4, &mut pixels).ok()?;
            let tint = tint_of(&pixels);
            Some(Cover { size: px, pixels, tint })
        }
    }
}

fn id_of(s: &Session) -> String {
    s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default()
}

fn tint_of(px: &[u8]) -> [f32; 3] {
    let (mut r, mut g, mut b, mut wsum) = (0f32, 0f32, 0f32, 0f32);
    for p in px.chunks_exact(4) {
        let (pb, pg, pr) = (p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        let max = pr.max(pg).max(pb);
        let min = pr.min(pg).min(pb);
        let sat = if max > 0.0 { (max - min) / max } else { 0.0 };
        let w = sat * sat * max + 0.01;
        r += pr * w;
        g += pg * w;
        b += pb * w;
        wsum += w;
    }
    if wsum <= 0.0 { [0.5, 0.5, 0.5] } else { [r / wsum, g / wsum, b / wsum] }
}

pub fn pretty_app(id: &str) -> String {
    let known = [("308046B0AF4A39CB", "Firefox"), ("MSEdge", "Edge")];
    if let Some((_, n)) = known.iter().find(|(k, _)| id.eq_ignore_ascii_case(k)) {
        return n.to_string();
    }
    let mut s = id.rsplit(['\\', '/']).next().unwrap_or(id).to_string();
    if s.to_ascii_lowercase().ends_with(".exe") {
        s.truncate(s.len() - 4);
    }
    if let Some((pkg, app)) = s.split_once('!') {
        if !app.eq_ignore_ascii_case("app") && !app.is_empty() {
            return app.to_string();
        }
        let pkg = pkg.split('_').next().unwrap_or(pkg);
        return pkg.rsplit('.').next().unwrap_or(pkg).to_string();
    }
    s
}
