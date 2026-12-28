//! The same 20, 96 and 128 unit grids used in src/finder_icons.
//! Render an icon once per physical size and color. A cache key never
//! contains a filename. No file or Shell queries run during painting.

#[cfg(windows)]
pub use native::Canvas;

#[cfg(windows)]
mod native {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque, mem::size_of};
    use windows::{
        Win32::{
            Foundation::{COLORREF, RECT, SIZE},
            Graphics::Gdi::*,
        },
        core::w,
    };

    fn color(rgb: u32) -> COLORREF {
        COLORREF(rgb.swap_bytes() >> 8)
    }

    struct Font(HFONT);
    impl Drop for Font {
        fn drop(&mut self) {
            unsafe {
                let _ = DeleteObject(self.0.into());
            }
        }
    }

    struct Sprite {
        kind: String,
        tint: u32,
        size: i32,
        bitmap: HBITMAP,
    }

    impl Drop for Sprite {
        fn drop(&mut self) {
            unsafe {
                let _ = DeleteObject(self.bitmap.into());
            }
        }
    }

    impl Sprite {
        fn make(kind: &str, tint: u32, size: i32) -> Option<Self> {
            let pixels = raster(kind, tint, size as usize);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size,
                    biHeight: -size,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            // A top-down 32-bit DIB has no row padding. Its storage is
            // owned by the bitmap and is initialized before any GDI use.
            unsafe {
                let bitmap =
                    CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
                Some(Self {
                    kind: kind.to_owned(),
                    tint,
                    size,
                    bitmap,
                })
            }
        }
    }

    #[derive(Default)]
    struct Cache {
        items: VecDeque<Sprite>,
        pixels: usize,
    }

    impl Cache {
        fn sprite(&mut self, kind: &str, tint: u32, size: i32) -> Option<HBITMAP> {
            if let Some(item) = self
                .items
                .iter()
                .find(|s| s.size == size && s.tint == tint && s.kind == kind)
            {
                return Some(item.bitmap);
            }
            // At most 2 MiB of pixels and 128 bitmap handles per UI thread,
            // even during a zoom or flight animation across monitors.
            let area = (size * size) as usize;
            while self.items.len() >= 128 || self.pixels + area > 512 * 1024 {
                let old = self.items.pop_front()?;
                self.pixels -= (old.size * old.size) as usize;
            }
            let sprite = Sprite::make(kind, tint, size)?;
            let handle = sprite.bitmap;
            self.items.push_back(sprite);
            self.pixels += area;
            Some(handle)
        }
    }

    thread_local! {
        static SPRITES: RefCell<Cache>=RefCell::default();
        // Cache by physical height and weight across paint passes. Borrowing
        // an Rc keeps a selected font alive during nested menu painting.
        static FONTS:RefCell<VecDeque<(i32,bool,std::rc::Rc<Font>)>>=const {RefCell::new(VecDeque::new())};
    }

    pub struct Canvas {
        dc: HDC,
        source: HDC,
        dpi: i32,
        buffer: RefCell<Vec<u16>>,
    }

    impl Drop for Canvas {
        fn drop(&mut self) {
            unsafe {
                let _ = DeleteDC(self.source);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    impl Canvas {
        /// The caller owns the destination DC for the paint pass.
        pub fn new(hdc: HDC, dpi: u32) -> Self {
            Self {
                dc: hdc,
                source: unsafe { CreateCompatibleDC(Some(hdc)) },
                dpi: dpi as i32,
                buffer: RefCell::default(),
            }
        }

        fn px(&self, n: i32) -> i32 {
            ((n as i64 * self.dpi as i64 + 48).div_euclid(96)) as i32
        }

        fn bounds(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
            RECT {
                left: self.px(x),
                top: self.px(y),
                right: self.px(x + w),
                bottom: self.px(y + h),
            }
        }

        fn solid(&self, rect: RECT, tint: u32) {
            if rect.left >= rect.right || rect.top >= rect.bottom {
                return;
            }
            unsafe {
                let old = SetDCBrushColor(self.dc, color(tint));
                FillRect(self.dc, &rect, HBRUSH(GetStockObject(DC_BRUSH).0));
                SetDCBrushColor(self.dc, old);
            }
        }

        pub fn fill(&self, x: i32, y: i32, w: i32, h: i32, tint: u32) {
            self.solid(self.bounds(x, y, w, h), tint)
        }

        pub fn round(&self, x: i32, y: i32, w: i32, h: i32, r: i32, tint: u32) {
            let rect = self.bounds(x, y, w, h);
            let diameter = (2 * self.px(r))
                .min(rect.right - rect.left)
                .min(rect.bottom - rect.top);
            if diameter <= 1 {
                return self.solid(rect, tint);
            }
            let radius = diameter / 2;
            self.solid(
                RECT {
                    left: rect.left + radius,
                    right: rect.right - radius,
                    ..rect
                },
                tint,
            );
            self.solid(
                RECT {
                    top: rect.top + radius,
                    bottom: rect.bottom - radius,
                    ..rect
                },
                tint,
            );
            let x2 = rect.right - diameter;
            let y2 = rect.bottom - diameter;
            self.blit(rect.left, rect.top, diameter, "dot", tint);
            if x2 != rect.left {
                self.blit(x2, rect.top, diameter, "dot", tint);
            }
            if y2 != rect.top {
                self.blit(rect.left, y2, diameter, "dot", tint);
                if x2 != rect.left {
                    self.blit(x2, y2, diameter, "dot", tint);
                }
            }
        }

        // Measure and draw against the same face, weight and DPI. Windows
        // supplies Segoe UI. Wine otherwise maps the unavailable face to a
        // bitmap font, so request the GTK face from the host in that case.
        fn font(&self, size: i32, bold: bool) -> Option<std::rc::Rc<Font>> {
            static WINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            FONTS.with_borrow_mut(|fonts| {
                let px = self.px(size).max(1);
                if let Some((_, _, font)) = fonts.iter().find(|(s, b, _)| *s == px && *b == bold) {
                    return Some(font.clone());
                }
                let (face, quality) = if *WINE.get_or_init(crate::operations::wine) {
                    (w!("Adwaita Sans"), ANTIALIASED_QUALITY)
                } else {
                    (w!("Segoe UI"), CLEARTYPE_QUALITY)
                };
                let weight = if bold { FW_SEMIBOLD } else { FW_NORMAL };
                let font = unsafe {
                    CreateFontW(
                        -px,
                        0,
                        0,
                        0,
                        weight.0 as i32,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_TT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        quality,
                        0,
                        face,
                    )
                };
                if font.is_invalid() {
                    return None;
                }
                let font = std::rc::Rc::new(Font(font));
                if fonts.len() >= 16 {
                    fonts.pop_front();
                }
                fonts.push_back((px, bold, font.clone()));
                Some(font)
            })
        }

        pub fn text_width(&self, s: &str, size: i32, bold: bool) -> i32 {
            if s.is_empty() {
                return 0;
            }
            let Some(font) = self.font(size, bold) else {
                return 0;
            };
            let mut buffer = self.buffer.borrow_mut();
            buffer.clear();
            buffer.extend(s.encode_utf16());
            let mut extent = SIZE::default();
            unsafe {
                let old = SelectObject(self.dc, font.0.into());
                let _ = GetTextExtentPoint32W(self.dc, &buffer, &mut extent);
                SelectObject(self.dc, old);
            }
            // Round outwards so a fractional scale never clips the final glyph.
            (extent.cx.max(0) as u32 * 96).div_ceil(self.dpi.max(1) as u32) as i32
        }

        pub fn text(
            &self,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            text: &str,
            size: i32,
            bold: bool,
            center: bool,
            tint: u32,
        ) {
            if text.is_empty() || w <= 0 || h <= 0 {
                return;
            }
            let mut bounds = self.bounds(x, y, w, h);
            let mut buffer = self.buffer.borrow_mut();
            buffer.clear();
            buffer.extend(text.encode_utf16());
            let Some(font) = self.font(size, bold) else {
                return;
            };
            let mut flags = DT_NOPREFIX | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;
            if center {
                flags |= DT_CENTER;
            }
            unsafe {
                let old = SelectObject(self.dc, font.0.into());
                let mode = SetBkMode(self.dc, TRANSPARENT);
                let prior = SetTextColor(self.dc, color(tint));
                DrawTextW(self.dc, &mut buffer, &mut bounds, flags);
                SetTextColor(self.dc, prior);
                SetBkMode(self.dc, BACKGROUND_MODE(mode as u32));
                SelectObject(self.dc, old);
            }
        }

        fn blit(&self, x: i32, y: i32, side: i32, kind: &str, tint: u32) {
            if side <= 0 || self.source.is_invalid() {
                return;
            }
            let size = side.min(256);
            SPRITES.with_borrow_mut(|cache| {
                let Some(sprite) = cache.sprite(kind, tint, size) else {
                    return;
                };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                    BlendFlags: 0,
                };
                // A sprite is never selected in two DCs. Deselect it before
                // releasing the cache borrow to allow eviction on the next use.
                unsafe {
                    let old = SelectObject(self.source, sprite.into());
                    if old.is_invalid() {
                        return;
                    }
                    let _ = AlphaBlend(
                        self.dc,
                        x,
                        y,
                        side,
                        side,
                        self.source,
                        0,
                        0,
                        size,
                        size,
                        blend,
                    );
                    SelectObject(self.source, old);
                }
            });
        }

        pub fn icon(&self, x: i32, y: i32, size: i32, name: &str, tint: u32) {
            self.blit(self.px(x), self.px(y), self.px(size), name, tint);
        }

        pub fn file(&self, x: i32, y: i32, size: i32, name: &str, is_dir: bool, accent: u32) {
            if is_dir {
                // Ordinary directories share one piece of artwork regardless of
                // their name. A label like "Archive" does not imply a special role.
                self.icon(x, y, size, "dir-", folder_tint(accent));
            } else {
                let (kind, color, label) = document(name);
                if size <= 28 {
                    self.icon(x, y, size, small_document(kind, label), accent);
                    return;
                }
                self.icon(x, y, size, kind, color);
                if size >= 40 {
                    let em = if label.len() >= 4 { 16 } else { 19 };
                    self.text(
                        x,
                        y + size * 85 / 128,
                        size,
                        size * 28 / 128,
                        label,
                        (size * em / 128).max(6),
                        true,
                        true,
                        0xffffff,
                    );
                }
            }
        }
    }
}

pub(crate) fn folder_tint(accent: u32) -> u32 {
    match accent {
        0x269efa => 0x299ef5,
        0xe65780 => 0xad1847,
        other => other,
    }
}

fn small_document(kind: &str, label: &str) -> &'static str {
    match kind {
        "page-music" => "music",
        "page-photo" => "photo",
        "page-play" => "video",
        "page-code" => "code",
        "page-app" => "app",
        "page" if matches!(label, "TXT" | "MD") => "text",
        "page-table" if label == "CSV" => "file",
        _ => "document",
    }
}

fn document(name: &str) -> (&'static str, u32, &'static str) {
    // Fold known ASCII suffixes without allocating per visible file each frame.
    let mut suffix = [0u8; 8];
    let ext = name.rsplit_once('.').and_then(|(_, ext)| {
        let buf = suffix.get_mut(..ext.len())?;
        buf.copy_from_slice(ext.as_bytes());
        buf.make_ascii_lowercase();
        std::str::from_utf8(buf).ok()
    });
    match ext {
        Some("pdf") => ("page", 0xd93348, "PDF"),
        Some("docx") => ("page", 0x2464cb, "DOCX"),
        Some("odt") => ("page", 0x2464cb, "ODT"),
        Some("doc" | "rtf") => ("page", 0x2464cb, "DOC"),
        Some("xlsx") => ("page-table", 0x128357, "XLSX"),
        Some("ods") => ("page-table", 0x128357, "ODS"),
        Some("xls") => ("page-table", 0x128357, "XLS"),
        Some("csv" | "tsv") => ("page-table", 0x128357, "CSV"),
        Some("pptx") => ("page-chart", 0xd44d23, "PPTX"),
        Some("odp") => ("page-chart", 0xd44d23, "ODP"),
        Some("ppt") => ("page-chart", 0xd44d23, "PPT"),
        Some("txt" | "log") => ("page", 0x53647a, "TXT"),
        Some("md" | "markdown") => ("page", 0x53647a, "MD"),
        Some("7z") => ("page-zip", 0x53647a, "7Z"),
        Some("rar") => ("page-zip", 0x53647a, "RAR"),
        Some("tar" | "tgz" | "gz" | "xz" | "bz2" | "zst") => ("page-zip", 0x53647a, "TAR"),
        Some("zip") => ("page-zip", 0x53647a, "ZIP"),
        Some("mp4" | "mkv" | "mov" | "avi" | "webm") => ("page-play", 0x7745c3, "VIDEO"),
        Some("mp3" | "wav" | "aac" | "flac" | "ogg") => ("page-music", 0xb93281, "AUDIO"),
        Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "avif") => {
            ("page-photo", 0x12afab, "IMG")
        }
        Some("html" | "htm") => ("page-code", 0xd44d23, "HTML"),
        Some("yaml" | "yml") => ("page-code", 0xd44d23, "YAML"),
        Some("xml") => ("page-code", 0x2464cb, "XML"),
        Some("ts") => ("page-code", 0x2464cb, "TS"),
        Some("json") => ("page-code", 0x53647a, "JSON"),
        Some("rs" | "py" | "js" | "c" | "cpp" | "h" | "css" | "toml" | "sh") => {
            ("page-code", 0xd44d23, "CODE")
        }
        Some("exe" | "msi" | "msix" | "lnk") => ("page-app", 0x2464cb, "APP"),
        _ => ("page", 0x53647a, "FILE"),
    }
}

// Draw each shape over its clipped extent in a supersampled square. One
// temporary buffer is used on a cache miss. The output is premultiplied BGRA.
struct Art {
    side: usize,
    scale: f32,
    x: f32,
    y: f32,
    width: f32,
    color: u32,
    samples: Vec<u32>,
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |n: u32| {
        let low = ((a >> n) & 255) as f32;
        let high = ((b >> n) & 255) as f32;
        ((low + t * (high - low)).round() as u32) << n
    };
    channel(0) | channel(8) | channel(16)
}

fn raster(kind: &str, tint: u32, size: usize) -> Vec<u32> {
    let factor = if size <= 36 {
        4
    } else if size <= 112 {
        3
    } else {
        2
    };
    let side = size * factor;
    let mut art = Art {
        side,
        scale: side as f32 / 20.,
        x: 0.,
        y: 0.,
        width: 1.6,
        color: tint,
        samples: vec![0; side * side],
    };
    if let Some(symbol) = kind.strip_prefix("dir-") {
        art.scale = side as f32 / 96.;
        art.folder(tint, symbol)
    } else if kind == "page" || kind.starts_with("page-") {
        art.scale = side as f32 / 128.;
        art.page(tint, kind)
    } else {
        art.glyph(kind);
    }
    let mut out = Vec::with_capacity(size * size);
    let count = (factor * factor) as u32;
    for rows in art.samples.chunks_exact(factor * side) {
        for x in (0..side).step_by(factor) {
            let mut rb = 0;
            let mut ag = 0;
            for row in rows.chunks_exact(side) {
                for &pixel in &row[x..x + factor] {
                    rb += pixel & 0x00ff00ff;
                    ag += (pixel >> 8) & 0x00ff00ff;
                }
            }
            let channel = |v: u32| ((v & 65535) + count / 2) / count;
            out.push(
                channel(rb)
                    | (channel(ag) << 8)
                    | (channel(rb >> 16) << 16)
                    | (channel(ag >> 16) << 24),
            );
        }
    }
    out
}

impl Art {
    fn paint(&mut self, bounds: [f32; 4], mut covers: impl FnMut(f32, f32) -> bool) {
        let [left, top, right, bottom] = bounds;
        let s = self.scale;
        let x0 = ((self.x + left * s).floor() as usize).min(self.side);
        let y0 = ((self.y + top * s).floor() as usize).min(self.side);
        let x1 = ((self.x + right * s).ceil() as usize).min(self.side);
        let y1 = ((self.y + bottom * s).ceil() as usize).min(self.side);
        let color = 0xff000000 | self.color;
        for j in y0..y1 {
            let y = (j as f32 + 0.5 - self.y) / s;
            for i in x0..x1 {
                if covers((i as f32 + 0.5 - self.x) / s, y) {
                    self.samples[j * self.side + i] = color;
                }
            }
        }
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, stroke: bool) {
        let cx = x + w / 2.;
        let cy = y + h / 2.;
        let sw = if stroke { self.width / 2. } else { 0. };
        let (a, b) = (w / 2. - r, h / 2. - r);
        self.paint([x - sw, y - sw, x + w + sw, y + h + sw], |px, py| {
            let dx = (px - cx).abs() - a;
            let dy = (py - cy).abs() - b;
            let distance = if dx > 0. && dy > 0. {
                (dx * dx + dy * dy).sqrt()
            } else {
                dx.max(dy)
            };
            distance <= r + sw && (!stroke || distance >= r - sw)
        });
    }

    fn ring(&mut self, x: f32, y: f32, r: f32, stroke: bool) {
        self.rect(x - r, y - r, 2. * r, 2. * r, r, stroke);
    }

    fn line(&mut self, path: &[(i32, i32)]) {
        let r = self.width / 2.;
        for pair in path.windows(2) {
            let (a, b) = (pair[0].0 as f32, pair[0].1 as f32);
            let (c, d) = (pair[1].0 as f32, pair[1].1 as f32);
            let (u, v) = (c - a, d - b);
            let length = (u * u + v * v).max(1.);
            self.paint(
                [a.min(c) - r, b.min(d) - r, a.max(c) + r, b.max(d) + r],
                |x, y| {
                    let t = (((x - a) * u + (y - b) * v) / length).clamp(0., 1.);
                    let (dx, dy) = (x - a - u * t, y - b - v * t);
                    dx * dx + dy * dy <= r * r
                },
            );
        }
    }

    fn polygon(&mut self, points: &[(i32, i32)]) {
        let mut bbox = [f32::MAX, f32::MAX, 0., 0.];
        for &(x, y) in points {
            bbox[0] = bbox[0].min(x as f32);
            bbox[1] = bbox[1].min(y as f32);
            bbox[2] = bbox[2].max(x as f32);
            bbox[3] = bbox[3].max(y as f32);
        }
        self.paint(bbox, |x, y| {
            let mut inside = false;
            let mut p = points[points.len() - 1];
            for &q in points {
                if (p.1 as f32 > y) != (q.1 as f32 > y)
                    && x < p.0 as f32 + (y - p.1 as f32) * (q.0 - p.0) as f32 / (q.1 - p.1) as f32
                {
                    inside = !inside
                }
                p = q;
            }
            inside
        });
    }

    fn folder(&mut self, tint: u32, symbol: &str) {
        let (base, top, lip) = match tint {
            0x269efa | 0x299ef5 => (0x177dd4, 0x9ee0ff, 0x7dd4ff),
            0xad1847 => (0x820a33, 0xff8aa6, 0xfb84a1),
            _ => (
                mix(tint, 0, 0.18),
                mix(tint, 0xffffff, 0.56),
                mix(tint, 0xffffff, 0.39),
            ),
        };
        self.color = base;
        self.rect(4., 12., 36., 32., 6., false);
        self.polygon(&[(32, 12), (46, 20), (32, 20)]);
        self.rect(4., 20., 88., 64., 7., false);
        self.color = 0xebf7ff;
        self.rect(8., 25., 80., 32., 4., false);
        let s = self.scale;
        for (j, row) in self.samples.chunks_exact_mut(self.side).enumerate() {
            let y = (j as f32 + 0.5) / s;
            if !(30.0..84.).contains(&y) {
                continue;
            }
            let t = (y - 30.) / 54.;
            let color = if t < 0.05 {
                mix(top, lip, t * 20.)
            } else {
                mix(lip, tint, (t - 0.05) / 0.95)
            };
            let dy = (y - 57.).abs() - 20.;
            let inset = if dy > 0. {
                11. - (49. - dy * dy).max(0.).sqrt()
            } else {
                4.
            };
            let start = (inset * s).round() as usize;
            row[start..self.side - start].fill(color | 0xff000000);
        }
        if !symbol.is_empty() {
            self.color = if tint == 0xad1847 {
                0x540021
            } else {
                mix(tint, 0, 0.75)
            };
            self.width = 2.;
            self.x = 28. * s;
            self.y = 37. * s;
            self.scale = 2. * s;
            self.glyph(symbol);
        }
    }

    fn page(&mut self, tint: u32, kind: &str) {
        self.color = 0xb0bdcf;
        self.rect(21., 5., 86., 117., 8., false);
        self.color = 0xf4f7fb;
        self.rect(23., 7., 82., 113., 6., false);
        // Cut off the top corner at the paper fold.
        for (y, row) in self.samples.chunks_exact_mut(self.side).enumerate() {
            let py = (y as f32 + 0.5) / self.scale;
            let start = ((py + 74.) * self.scale).round() as usize;
            if start < self.side {
                row[start..].fill(0);
            }
        }
        self.color = 0xccd6e6;
        self.polygon(&[(80, 6), (106, 32), (80, 32)]);
        self.color = tint;
        self.rect(28., 85., 72., 28., 6., false);
        self.width = 3.;
        match kind {
            "page-table" => {
                self.rect(38., 40., 52., 36., 3., true);
                self.rect(38., 40., 52., 12., 2., false);
                self.line(&[(38, 64), (90, 64)]);
                for x in [55, 73] {
                    self.line(&[(x, 40), (x, 76)]);
                }
            }
            "page-chart" => {
                for (x, h) in [(38., 19.), (58., 35.), (78., 27.)] {
                    self.rect(x, 76. - h, 12., h, 2., false);
                }
            }
            "page-zip" => {
                for i in 0..7 {
                    self.rect(
                        55. + (i % 2) as f32 * 9.,
                        7. + i as f32 * 7.,
                        9.,
                        7.,
                        0.,
                        false,
                    );
                }
                self.rect(55., 57., 18., 19., 5., true);
            }
            "page-play" => {
                self.ring(64., 57., 20., true);
                self.polygon(&[(59, 47), (74, 57), (59, 67)]);
            }
            "page" => {
                self.width = 5.;
                self.line(&[(38, 30), (63, 30)]);
                self.color = 0x9cabbf;
                self.width = 3.;
                for y in [44, 54, 64, 74] {
                    self.line(&[(38, y), (if y == 74 { 70 } else { 90 }, y)]);
                }
            }
            other => {
                self.x = 34. * self.scale;
                self.y = 26. * self.scale;
                self.scale *= 3.;
                self.width = 1.6;
                self.glyph(other.trim_start_matches("page-"));
            }
        }
    }

    fn glyph(&mut self, name: &str) {
        match name {
            "dot" => self.ring(10., 10., 10., false),
            "back" => {
                self.line(&[(17, 10), (3, 10)]);
                self.line(&[(9, 4), (3, 10), (9, 16)]);
            }
            "forward" => {
                self.line(&[(3, 10), (17, 10)]);
                self.line(&[(11, 4), (17, 10), (11, 16)]);
            }
            "up" => self.line(&[(4, 13), (10, 7), (16, 13)]),
            "down" => self.line(&[(4, 7), (10, 13), (16, 7)]),
            "left" => self.line(&[(13, 4), (7, 10), (13, 16)]),
            "right" | "chevron" => self.line(&[(7, 4), (13, 10), (7, 16)]),
            "edit" => {
                self.polygon(&[(2, 18), (3, 13), (12, 4), (16, 8), (7, 17)]);
                self.polygon(&[(13, 3), (15, 1), (17, 1), (19, 3), (19, 5), (17, 7)]);
            }
            "grid" => {
                for x in [2.5, 11.5] {
                    for y in [2.5, 11.5] {
                        self.rect(x, y, 6., 6., 1.4, true);
                    }
                }
            }
            "list" => {
                for y in [4, 10, 16] {
                    self.ring(3., y as f32, 1., false);
                    self.line(&[(7, y), (17, y)]);
                }
            }
            "columns" | "sidebar" | "split" | "desktop" => {
                self.rect(1.5, 3., 17., 14., 2., true);
                match name {
                    "sidebar" => {
                        self.line(&[(8, 3), (8, 17)]);
                        for y in [7, 10, 13] {
                            self.line(&[(4, y), (5, y)]);
                        }
                    }
                    "columns" => {
                        for x in [7, 13] {
                            self.line(&[(x, 3), (x, 17)]);
                        }
                    }
                    "split" => self.line(&[(10, 3), (10, 17)]),
                    _ => {
                        self.line(&[(2, 7), (18, 7)]);
                        self.line(&[(14, 10), (15, 10)]);
                    }
                }
            }
            "gallery" => {
                self.rect(2., 3., 16., 10., 2., true);
                for x in [2, 9, 15] {
                    self.line(&[(x, 17), (x + 3, 17)]);
                }
            }
            "group" => {
                for y in [3, 12] {
                    self.rect(2., y as f32, 5., 5., 1., true);
                    for row in [y + 1, y + 4] {
                        self.line(&[(10, row), (18, row)]);
                    }
                }
            }
            "share" => {
                self.line(&[(6, 6), (10, 2), (14, 6)]);
                self.line(&[(10, 2), (10, 12)]);
                self.line(&[(6, 8), (3, 8), (3, 17), (17, 17), (17, 8), (14, 8)]);
            }
            "tag" => {
                self.line(&[(2, 3), (9, 3), (18, 12), (12, 18), (2, 9), (2, 3)]);
                self.ring(6., 7., 1., true);
            }
            "sort" => {
                self.line(&[(2, 5), (5, 2), (8, 5)]);
                self.line(&[(5, 2), (5, 17)]);
                for (y, end) in [(6, 12), (10, 15), (14, 18)] {
                    self.line(&[(9, y), (end, y)]);
                }
            }
            "more" | "recent" | "operations" | "download" => {
                self.ring(10., 10., 8., true);
                match name {
                    "more" => {
                        for x in [6., 10., 14.] {
                            self.ring(x, 10., 1., false);
                        }
                    }
                    "download" => {
                        self.line(&[(10, 5), (10, 14)]);
                        self.line(&[(6, 10), (10, 14), (14, 10)]);
                    }
                    _ => self.line(&[(10, 5), (10, 10), (6, 10)]),
                }
            }
            "search" => {
                self.ring(8.5, 8.5, 6., true);
                self.line(&[(13, 13), (18, 18)]);
            }
            "folder" | "new-folder" | "shared" => {
                self.line(&[(2, 8), (2, 5), (3, 4), (7, 4), (9, 6), (16, 6), (18, 8)]);
                self.line(&[(18, 9), (2, 9), (2, 15), (3, 16), (10, 16)]);
                if name == "folder" {
                    self.line(&[(10, 16), (17, 16), (18, 15), (18, 9)]);
                } else if name == "shared" {
                    self.ring(15., 12., 1.5, true);
                    self.line(&[(12, 17), (13, 15), (17, 15), (18, 17)]);
                } else {
                    self.line(&[(12, 14), (19, 14)]);
                    self.line(&[(15, 11), (15, 17)]);
                }
            }
            "app" => {
                self.width = 2.;
                self.line(&[(3, 17), (12, 3)]);
                self.line(&[(8, 3), (17, 17)]);
                self.line(&[(2, 13), (18, 13)]);
            }
            "cloud" => {
                self.ring(10., 9., 5.5, false);
                self.ring(5., 12., 3.8, false);
                self.ring(15., 12., 3.8, false);
                self.rect(5., 9., 10., 6.8, 0., false);
            }
            "star" => {
                let path = [
                    (10, 2),
                    (13, 8),
                    (18, 8),
                    (14, 12),
                    (15, 18),
                    (10, 15),
                    (5, 18),
                    (6, 12),
                    (2, 8),
                    (8, 8),
                    (10, 2),
                ];
                if self.x > 0. {
                    self.polygon(&path);
                } else {
                    self.line(&path);
                }
            }
            "heart" => {
                self.ring(6., 7., 4.5, false);
                self.ring(14., 7., 4.5, false);
                self.polygon(&[(2, 8), (10, 6), (18, 8), (16, 12), (10, 18), (4, 12)]);
            }
            "work" => {
                self.rect(1.5, 6., 17., 11., 2., true);
                self.line(&[(7, 6), (7, 3), (13, 3), (13, 6)]);
                self.line(&[(2, 10), (10, 11), (18, 10)]);
                self.line(&[(10, 11), (10, 13)]);
            }
            "code" => {
                self.line(&[(5, 6), (1, 10), (5, 14)]);
                self.line(&[(12, 3), (8, 17)]);
                self.line(&[(15, 6), (19, 10), (15, 14)]);
            }
            "book" => {
                self.line(&[
                    (10, 5),
                    (7, 3),
                    (2, 3),
                    (2, 15),
                    (7, 15),
                    (10, 17),
                    (13, 15),
                    (18, 15),
                    (18, 3),
                    (13, 3),
                    (10, 5),
                    (10, 17),
                ]);
            }
            "pin" => {
                self.line(&[(4, 18), (4, 2), (16, 2), (16, 18), (10, 14), (4, 18)]);
                self.line(&[(7, 8), (13, 8)]);
                self.line(&[(10, 5), (10, 11)]);
            }
            "server" => {
                for y in [3, 11] {
                    self.rect(2., y as f32, 16., 6., 1.5, true);
                    self.ring(5.5, (y + 3) as f32, 1., false);
                    self.line(&[(10, y + 3), (15, y + 3)]);
                }
            }
            "drive" => {
                self.rect(1.5, 10., 17., 6., 2., true);
                self.line(&[(2, 11), (5, 4), (15, 4), (18, 11)]);
                self.line(&[(5, 13), (9, 13)]);
                self.ring(15., 13., 1., false);
            }
            "file" | "text" => {
                self.width = 2.4;
                self.line(&[
                    (4, 3),
                    (5, 2),
                    (11, 2),
                    (16, 7),
                    (16, 17),
                    (15, 18),
                    (5, 18),
                    (4, 17),
                    (4, 3),
                ]);
                if name == "text" {
                    self.width = 1.5;
                    self.line(&[(10, 2), (10, 8), (16, 8)]);
                    self.line(&[(7, 11), (13, 11)]);
                    self.line(&[(7, 14), (12, 14)]);
                }
            }
            "document" => {
                self.line(&[(4, 2), (11, 2), (16, 7), (16, 18), (4, 18), (4, 2)]);
                self.line(&[(11, 2), (11, 7), (16, 7)]);
            }
            "music" => {
                self.line(&[(7, 15), (7, 5), (17, 2), (17, 13)]);
                self.line(&[(7, 8), (17, 5)]);
                self.ring(4.8, 15., 2.2, true);
                self.ring(14.8, 13., 2.2, true);
            }
            "photo" => {
                self.rect(1.5, 3., 17., 14., 2., true);
                self.ring(6., 7.5, 1.5, true);
                self.line(&[(2, 15), (7, 11), (10, 13), (14, 9), (18, 13)]);
            }
            "video" => {
                self.rect(2., 3., 16., 14., 1., true);
                for x in [5, 15] {
                    self.line(&[(x, 3), (x, 17)]);
                }
                for y in [7, 13] {
                    self.line(&[(2, y), (5, y)]);
                    self.line(&[(15, y), (18, y)]);
                }
                self.line(&[(5, 10), (15, 10)]);
            }
            "home" => {
                self.line(&[(2, 9), (10, 2), (18, 9)]);
                self.line(&[
                    (4, 8),
                    (4, 17),
                    (8, 17),
                    (8, 12),
                    (12, 12),
                    (12, 17),
                    (16, 17),
                    (16, 8),
                ]);
            }
            "trash" => {
                self.width = 2.2;
                self.line(&[(2, 5), (18, 5)]);
                self.line(&[(7, 5), (7, 2), (13, 2), (13, 5)]);
                self.line(&[(4, 5), (5, 17), (6, 18), (14, 18), (15, 17), (16, 5)]);
                for x in [8, 12] {
                    self.line(&[(x, 8), (x, 15)]);
                }
            }
            "refresh" => {
                self.line(&[(17, 3), (17, 8), (12, 8)]);
                self.line(&[
                    (17, 8),
                    (15, 4),
                    (12, 3),
                    (8, 3),
                    (5, 5),
                    (3, 8),
                    (3, 12),
                    (5, 15),
                    (8, 17),
                    (12, 17),
                    (15, 16),
                    (17, 13),
                ]);
            }
            "close" => {
                self.line(&[(4, 4), (16, 16)]);
                self.line(&[(4, 16), (16, 4)]);
            }
            "plus" => {
                self.line(&[(3, 10), (17, 10)]);
                self.line(&[(10, 3), (10, 17)]);
            }
            "check" => self.line(&[(3, 10), (8, 15), (17, 5)]),
            "eye" => {
                self.line(&[
                    (1, 10),
                    (4, 6),
                    (8, 4),
                    (12, 4),
                    (16, 6),
                    (19, 10),
                    (16, 14),
                    (12, 16),
                    (8, 16),
                    (4, 14),
                    (1, 10),
                ]);
                self.ring(10., 10., 3., true);
            }
            "settings" => {
                self.ring(10., 10., 6., true);
                self.ring(10., 10., 2., true);
                for (x, y) in [
                    (6, 0),
                    (-6, 0),
                    (0, 6),
                    (0, -6),
                    (4, 4),
                    (-4, 4),
                    (4, -4),
                    (-4, -4),
                ] {
                    self.line(&[(10 + x, 10 + y), (10 + x * 3 / 2, 10 + y * 3 / 2)]);
                }
            }
            "copy" => {
                self.rect(7., 7., 10., 11., 1.5, true);
                self.line(&[(5, 13), (3, 13), (3, 2), (13, 2), (13, 5)]);
            }
            "cut" => {
                self.ring(5., 5., 2.5, true);
                self.ring(5., 15., 2.5, true);
                self.line(&[(7, 7), (17, 16)]);
                self.line(&[(7, 13), (17, 4)]);
            }
            "paste" => {
                self.rect(3., 4., 14., 14., 2., true);
                self.rect(7., 2., 6., 4., 1., true);
            }
            "redo" => {
                self.line(&[(13, 3), (18, 8), (13, 13)]);
                self.line(&[(18, 8), (8, 8), (5, 9), (3, 12), (3, 16)]);
            }
            "undo" => {
                self.line(&[(7, 3), (2, 8), (7, 13)]);
                self.line(&[(2, 8), (12, 8), (15, 9), (17, 12), (17, 16)]);
            }
            _ => self.glyph("more"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_and_compact_icons_follow_the_linux_artwork() {
        assert_eq!(folder_tint(0x269efa), 0x299ef5);
        assert_eq!(folder_tint(0xe65780), 0xad1847);
        let grid = raster("dir-", 0x299ef5, 72);
        let occupied = |row: &&[u32]| row.iter().any(|p| p >> 24 != 0);
        assert_eq!(grid.chunks_exact(72).filter(occupied).count(), 54);
        assert_eq!(
            grid[36 * 72..37 * 72]
                .iter()
                .filter(|p| **p >> 24 != 0)
                .count(),
            66
        );
        for (name, label, small) in [
            ("book.XLSX", "XLSX", "document"),
            ("report.CsV", "CSV", "file"),
            ("notes.Md", "MD", "text"),
            ("作業.JSON", "JSON", "code"),
            ("file.verylongsuffix", "FILE", "document"),
        ] {
            let (kind, _, actual) = document(name);
            assert_eq!(actual, label);
            assert_eq!(small_document(kind, actual), small);
        }
        let fallback = raster("more", 0xffffff, 20);
        for icon in ["edit", "file", "text", "left", "right", "redo"] {
            assert_ne!(raster(icon, 0xffffff, 20), fallback);
        }
    }

    #[test]
    fn rasterized_icons_are_premultiplied_and_reuse_named_styles() {
        for size in [1, 16, 19, 76, 128, 256] {
            for symbol in [
                "dir-",
                "dir-photo",
                "page",
                "page-code",
                "grid",
                "music",
                "trash",
            ] {
                let data = raster(symbol, 0x299ef5, size);
                assert_eq!(data.len(), size * size);
                if size > 1 {
                    assert!(data.contains(&0));
                    assert!(data.iter().any(|&px| px >> 24 > 0));
                }
                for px in data {
                    let [a, r, g, b] = px.to_be_bytes();
                    assert!(r <= a && g <= a && b <= a);
                }
            }
        }
    }
}
