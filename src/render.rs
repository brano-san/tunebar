use std::sync::Arc;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows_core::{Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::layout::SCALE;
use crate::media::{Cover, Track};

const COVER_X: f32 = 4.0;
const COVER: f32 = 36.0;
const INFO_X: f32 = 48.0;
const INFO_W: f32 = 185.0;
const BTN_X: f32 = 241.0;
const BTN: f32 = 32.0;

pub struct Theme {
    pub dark: bool,
    pub accent: D2D1_COLOR_F,
}

pub struct View<'a> {
    pub track: Option<&'a Track>,
    pub hover: f32,
    pub border: bool,
    pub hot: Option<usize>,
    pub pressed: Option<usize>,
    pub enter: f32,
    pub theme: &'a Theme,
}

struct Icon {
    fill: ID2D1Geometry,
    stroke: Option<ID2D1Geometry>,
    grid: f32,
    width: f32,
}

struct Icons {
    play: Icon,
    pause: Icon,
    prev: Icon,
    next: Icon,
    note: Icon,
}

pub struct Renderer {
    factory: ID2D1Factory,
    format: IDWriteTextFormat,
    round: ID2D1StrokeStyle,
    icons: Icons,
    rt: Option<(ID2D1DCRenderTarget, u32)>,
    brush: Option<ID2D1SolidColorBrush>,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    size: (i32, i32),
    cover: Option<(Arc<Cover>, ID2D1Bitmap)>,
    border: Option<((i32, i32, u32), ID2D1Geometry)>,
}

fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}

fn rrect(l: f32, t: f32, r: f32, b: f32, rx: f32, ry: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect(l, t, r, b), radiusX: rx, radiusY: ry }
}

fn v(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

unsafe fn poly(f: &ID2D1Factory, pts: &[(f32, f32)]) -> Result<ID2D1Geometry> {
    unsafe {
        let g = f.CreatePathGeometry()?;
        let s = g.Open()?;
        s.BeginFigure(v(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
        let rest: Vec<Vector2> = pts[1..].iter().map(|p| v(p.0, p.1)).collect();
        s.AddLines(&rest);
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
        s.Close()?;
        g.cast()
    }
}

unsafe fn rr(f: &ID2D1Factory, l: f32, t: f32, r: f32, b: f32, rad: f32) -> Result<ID2D1Geometry> {
    unsafe { f.CreateRoundedRectangleGeometry(&rrect(l, t, r, b, rad, rad))?.cast() }
}

unsafe fn ell(f: &ID2D1Factory, cx: f32, cy: f32, rx: f32, ry: f32) -> Result<ID2D1Geometry> {
    unsafe { f.CreateEllipseGeometry(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: rx, radiusY: ry })?.cast() }
}

unsafe fn group(f: &ID2D1Factory, items: Vec<ID2D1Geometry>) -> Result<ID2D1Geometry> {
    unsafe {
        let items: Vec<Option<ID2D1Geometry>> = items.into_iter().map(Some).collect();
        f.CreateGeometryGroup(D2D1_FILL_MODE_WINDING, &items)?.cast()
    }
}

impl Icons {
    unsafe fn new(f: &ID2D1Factory) -> Result<Self> {
        unsafe {
            let play_tri = poly(f, &[(6.25, 4.6), (19.4, 12.0), (6.25, 19.4)])?;
            let prev_tri = poly(f, &[(16.25, 4.4), (16.25, 15.6), (7.4, 10.0)])?;
            let next_tri = poly(f, &[(3.75, 4.4), (3.75, 15.6), (12.6, 10.0)])?;
            Ok(Self {
                play: Icon { fill: play_tri.clone(), stroke: Some(play_tri), grid: 24.0, width: 2.5 },
                pause: Icon {
                    fill: group(f, vec![rr(f, 4.0, 3.0, 11.0, 21.0, 1.75)?, rr(f, 13.0, 3.0, 20.0, 21.0, 1.75)?])?,
                    stroke: None,
                    grid: 24.0,
                    width: 0.0,
                },
                prev: Icon {
                    fill: group(f, vec![rr(f, 2.5, 3.0, 4.5, 17.0, 1.0)?, prev_tri.clone()])?,
                    stroke: Some(prev_tri),
                    grid: 20.0,
                    width: 2.5,
                },
                next: Icon {
                    fill: group(f, vec![rr(f, 15.5, 3.0, 17.5, 17.0, 1.0)?, next_tri.clone()])?,
                    stroke: Some(next_tri),
                    grid: 20.0,
                    width: 2.5,
                },
                note: Icon {
                    fill: group(
                        f,
                        vec![
                            ell(f, 5.75, 14.75, 2.75, 2.25)?,
                            ell(f, 14.25, 12.75, 2.75, 2.25)?,
                            rr(f, 7.0, 5.5, 8.5, 14.75, 0.5)?,
                            rr(f, 15.5, 3.0, 17.0, 12.75, 0.5)?,
                            poly(f, &[(7.0, 5.5), (17.0, 2.75), (17.0, 5.6), (7.0, 8.35)])?,
                        ],
                    )?,
                    stroke: None,
                    grid: 20.0,
                    width: 0.0,
                },
            })
        }
    }
}

pub fn content_point(h: i32, dpi: u32, x: i32, y: i32) -> (f32, f32) {
    let d = dpi as f32 / 96.0;
    let cy = h as f32 / d / 2.0;
    let (xd, yd) = (x as f32 / d, y as f32 / d);
    (xd / SCALE, cy + (yd - cy) / SCALE)
}

pub fn button_at(h: i32, dpi: u32, x: i32, y: i32) -> Option<usize> {
    let (px, py) = content_point(h, dpi, x, y);
    let cy = h as f32 / (dpi as f32 / 96.0) / 2.0;
    if py < cy - BTN / 2.0 + 0.5 || py > cy + BTN / 2.0 + 0.5 {
        return None;
    }
    (0..3).find(|&i| {
        let l = BTN_X + BTN * i as f32;
        px >= l && px < l + BTN
    })
}

pub fn tint_color(t: [f32; 3], dark: bool) -> D2D1_COLOR_F {
    let (r, g, b) = (t[0], t[1], t[2]);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let (h, s) = if d < 1e-5 {
        (0.0, 0.0)
    } else {
        let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
        let h = if max == r {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        (h / 6.0, s)
    };
    let l = if dark { l.clamp(0.62, 0.80) } else { l.clamp(0.28, 0.42) };
    let hue = |p: f32, q: f32, mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    if s == 0.0 {
        return color(l, l, l, 1.0);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    color(hue(p, q, h + 1.0 / 3.0), hue(p, q, h), hue(p, q, h - 1.0 / 3.0), 1.0)
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = dwrite.CreateTextFormat(
                w!("Segoe UI Variable Text"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.0,
                w!(""),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let sign = dwrite.CreateEllipsisTrimmingSign(&format)?;
            format.SetTrimming(
                &DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 },
                &sign,
            )?;
            let round = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            let icons = Icons::new(&factory)?;
            let dc = CreateCompatibleDC(None);
            Ok(Self {
                factory,
                format,
                round,
                icons,
                rt: None,
                brush: None,
                dc,
                bmp: HBITMAP::default(),
                old: HGDIOBJ::default(),
                size: (0, 0),
                cover: None,
                border: None,
            })
        }
    }

    unsafe fn ensure_surface(&mut self, w: i32, h: i32) -> Result<()> {
        unsafe {
            if self.size == (w, h) && !self.bmp.is_invalid() {
                return Ok(());
            }
            if !self.bmp.is_invalid() {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bmp.into());
            }
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            self.bmp = CreateDIBSection(Some(self.dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            self.old = SelectObject(self.dc, self.bmp.into());
            self.size = (w, h);
            Ok(())
        }
    }

    unsafe fn ensure_target(&mut self, dpi: u32) -> Result<ID2D1DCRenderTarget> {
        unsafe {
            if let Some((rt, d)) = &self.rt {
                if *d == dpi {
                    return Ok(rt.clone());
                }
            }
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: dpi as f32,
                dpiY: dpi as f32,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = self.factory.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.brush = Some(rt.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None)?);
            self.cover = None;
            self.rt = Some((rt.clone(), dpi));
            Ok(rt)
        }
    }

    unsafe fn border_geometry(&mut self, w: i32, h: i32, dpi: u32, wd: f32, hd: f32) -> Result<ID2D1Geometry> {
        unsafe {
            if let Some((k, g)) = &self.border {
                if *k == (w, h, dpi) {
                    return Ok(g.clone());
                }
            }
            let outer = self.factory.CreateRoundedRectangleGeometry(&rrect(0.0, 0.0, wd, hd - 1.25, 5.0, 5.0))?;
            let inner = self.factory.CreateRoundedRectangleGeometry(&rrect(0.0, 1.25, wd, hd + 4.0, 5.0, 3.75))?;
            let path = self.factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            outer.CombineWithGeometry(&inner, D2D1_COMBINE_MODE_EXCLUDE, None, 0.25, &sink)?;
            sink.Close()?;
            let g: ID2D1Geometry = path.cast()?;
            self.border = Some(((w, h, dpi), g.clone()));
            Ok(g)
        }
    }

    unsafe fn cover_bitmap(&mut self, rt: &ID2D1DCRenderTarget, c: &Arc<Cover>) -> Option<ID2D1Bitmap> {
        unsafe {
            if let Some((k, b)) = &self.cover {
                if Arc::ptr_eq(k, c) {
                    return Some(b.clone());
                }
            }
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let b = rt
                .CreateBitmap(
                    D2D_SIZE_U { width: c.size, height: c.size },
                    Some(c.pixels.as_ptr() as _),
                    c.size * 4,
                    &props,
                )
                .ok()?;
            self.cover = Some((c.clone(), b.clone()));
            Some(b)
        }
    }

    unsafe fn icon(&self, rt: &ID2D1DCRenderTarget, base: &Matrix3x2, icon: &Icon, cx: f32, cy: f32, size: f32, brush: &ID2D1SolidColorBrush) {
        unsafe {
            let k = size / icon.grid;
            let m = Matrix3x2::scale(k, k) * Matrix3x2::translation(cx - size / 2.0, cy - size / 2.0) * base;
            rt.SetTransform(&m);
            rt.FillGeometry(&icon.fill, brush, None);
            if let Some(s) = &icon.stroke {
                rt.DrawGeometry(s, brush, icon.width, &self.round);
            }
            rt.SetTransform(base);
        }
    }

    pub fn paint(&mut self, hwnd: HWND, w: i32, h: i32, dpi: u32, view: &View) -> Result<()> {
        unsafe {
            if w <= 0 || h <= 0 {
                return Ok(());
            }
            self.ensure_surface(w, h)?;
            let rt = self.ensure_target(dpi)?;
            let brush = self.brush.clone().unwrap();
            rt.BindDC(self.dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            rt.BeginDraw();
            let r = self.draw(&rt, &brush, w, h, dpi, view);
            let end = rt.EndDraw(None, None);
            if end.is_err() {
                self.rt = None;
                self.brush = None;
                self.cover = None;
            }
            r?;
            end?;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                None,
                Some(&SIZE { cx: w, cy: h }),
                Some(self.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    unsafe fn draw(&mut self, rt: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, w: i32, h: i32, dpi: u32, view: &View) -> Result<()> {
        unsafe {
            let d = dpi as f32 / 96.0;
            let (wd, hd) = (w as f32 / d, h as f32 / d);
            let dark = view.theme.dark;
            let fg = if dark { color(1.0, 1.0, 1.0, 1.0) } else { color(0x1C as f32 / 255.0, 0x1C as f32 / 255.0, 0x1C as f32 / 255.0, 0xE4 as f32 / 255.0) };

            rt.SetTransform(&Matrix3x2::identity());
            rt.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            brush.SetOpacity(1.0);
            brush.SetColor(&color(0.0, 0.0, 0.0, 1.0 / 255.0));
            rt.FillRoundedRectangle(&rrect(0.0, 0.0, wd, hd, 6.0, 6.0), brush);

            let track = view.track;
            if track.is_some() {
                if view.hover > 0.0 {
                    let a = if dark { 197.0 / 255.0 * 0.075 } else { 0.6 };
                    brush.SetColor(&color(1.0, 1.0, 1.0, a * view.hover));
                    rt.FillRoundedRectangle(&rrect(0.0, 0.0, wd, hd, 6.0, 6.0), brush);
                }
                if view.border {
                    let g = self.border_geometry(w, h, dpi, wd, hd)?;
                    let a = 93.0 / 255.0 * if dark { 0.25 } else { 1.0 };
                    brush.SetColor(&color(1.0, 1.0, 1.0, a));
                    rt.FillGeometry(&g, brush, None);
                }
            }

            let cy = hd / 2.0;
            let base = Matrix3x2::scale_around(SCALE, SCALE, v(0.0, cy));
            rt.SetTransform(&base);

            let tint = match track.and_then(|t| t.cover.as_ref()) {
                Some(c) => tint_color(c.tint, dark),
                None => view.theme.accent,
            };

            let shift = if track.is_some() { 1.0 } else { 1.5 };
            let (cl, ct) = (COVER_X, cy - COVER / 2.0 + shift);
            let (ccx, ccy) = (cl + COVER / 2.0, ct + COVER / 2.0);
            match track {
                Some(t) => {
                    let bmp = t.cover.as_ref().and_then(|c| self.cover_bitmap(rt, c).map(|b| (b, c.size)));
                    if let Some((bmp, px)) = bmp {
                        let paused = !t.playing;
                        let bb = rt.CreateBitmapBrush(
                            &bmp,
                            Some(&D2D1_BITMAP_BRUSH_PROPERTIES {
                                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            }),
                            Some(&D2D1_BRUSH_PROPERTIES { opacity: if paused { 0.4 } else { 1.0 }, transform: Matrix3x2::identity() }),
                        )?;
                        let k = COVER / px as f32;
                        bb.SetTransform(&(Matrix3x2::scale(k, k) * Matrix3x2::translation(cl, ct)));
                        rt.FillRoundedRectangle(&rrect(cl, ct, cl + COVER, ct + COVER, 5.0, 5.0), &bb);
                        if paused {
                            brush.SetColor(&tint);
                            self.icon(rt, &base, &self.icons.pause, ccx, ccy, 24.0, brush);
                        }
                    } else {
                        brush.SetColor(&tint);
                        self.icon(rt, &base, &self.icons.note, ccx, ccy + 1.0, 24.0, brush);
                    }
                }
                None => {
                    brush.SetColor(&tint);
                    self.icon(rt, &base, &self.icons.note, ccx, ccy + 1.0, 24.0, brush);
                }
            }

            let Some(t) = track else { return Ok(()) };
            let e = view.enter;
            let tx = -10.0 * (1.0 - e);

            let title: Vec<u16> = t.title.encode_utf16().collect();
            let artist: Vec<u16> = t.artist.encode_utf16().collect();
            let top = if artist.is_empty() { cy - 9.5 } else { cy - 18.25 };
            brush.SetColor(&fg);
            brush.SetOpacity(e);
            rt.DrawText(
                &title,
                &self.format,
                &rect(INFO_X + tx, top, INFO_X + INFO_W + tx, top + 19.0),
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            if !artist.is_empty() {
                brush.SetOpacity(e * 0.5);
                rt.DrawText(
                    &artist,
                    &self.format,
                    &rect(INFO_X + tx, top + 17.5, INFO_X + INFO_W + tx, top + 36.5),
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            for i in 0..3 {
                let l = BTN_X + BTN * i as f32 + tx;
                let bt = cy - BTN / 2.0 + 0.5;
                let enabled = t.can[i];
                if enabled && (view.hot == Some(i) || view.pressed == Some(i)) {
                    let pressed = view.pressed == Some(i);
                    let c = match (dark, pressed) {
                        (true, false) => color(1.0, 1.0, 1.0, 0x0F as f32 / 255.0),
                        (true, true) => color(1.0, 1.0, 1.0, 0x0A as f32 / 255.0),
                        (false, false) => color(0.0, 0.0, 0.0, 0x09 as f32 / 255.0),
                        (false, true) => color(0.0, 0.0, 0.0, 0x06 as f32 / 255.0),
                    };
                    brush.SetColor(&c);
                    brush.SetOpacity(e);
                    rt.FillRoundedRectangle(&rrect(l, bt, l + BTN, bt + BTN, 4.0, 4.0), brush);
                }
                let mut op = e;
                if !enabled {
                    op *= 0.5;
                } else if view.pressed == Some(i) {
                    op *= 0.77;
                }
                brush.SetColor(&fg);
                brush.SetOpacity(op);
                let icon = match i {
                    0 => &self.icons.prev,
                    1 if t.playing => &self.icons.pause,
                    1 => &self.icons.play,
                    _ => &self.icons.next,
                };
                self.icon(rt, &base, icon, l + BTN / 2.0, bt + BTN / 2.0, 16.0, brush);
            }
            brush.SetOpacity(1.0);
            Ok(())
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            if !self.bmp.is_invalid() {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bmp.into());
            }
            let _ = DeleteDC(self.dc);
        }
    }
}
