use super::*;
#[derive(Copy, Clone)]
pub(super) struct Palette {
    pub(super) bg: u32,
    pub(super) bar: u32,
    pub(super) rail: u32,
    pub(super) hover: u32,
    pub(super) edge: u32,
    pub(super) fg: u32,
    pub(super) soft: u32,
    pub(super) accent: u32,
    pub(super) select: u32,
}
pub(super) fn palette(theme: usize) -> Palette {
    let mut c = Palette {
        bg: 0x1e1f22,
        bar: 0x232427,
        rail: 0x2a2b2f,
        hover: 0x3b3c40,
        edge: 0x36373b,
        fg: 0xf0f0f3,
        soft: 0xb3b4b9,
        accent: 0x2c98ff,
        select: 0x0867d5,
    };
    match theme {
        1 => {
            c = Palette {
                bg: 0xffffff,
                bar: 0xf6f6f8,
                rail: 0xeceef1,
                hover: 0xdce3eb,
                edge: 0xd5d7da,
                fg: 0x24262b,
                soft: 0x62666e,
                accent: 0x269efa,
                select: 0x0867d5,
            }
        }
        2 => {
            c.bg = 0x151f2d;
            c.bar = 0x192737;
            c.rail = 0x1e3044;
            c.hover = 0x2a455f;
            c.edge = 0x32465c;
            c.accent = 0x46bcff;
            c.select = 0x1778c2
        }
        3 => {
            c.bg = 0x24181f;
            c.bar = 0x301d27;
            c.rail = 0x3b202c;
            c.hover = 0x593143;
            c.edge = 0x4a2e3c;
            c.accent = 0xe65780;
            c.select = 0xbc345e
        }
        _ => {}
    }
    c
}
struct Frame<'a> {
    g: &'a Canvas,
    c: Palette,
    dc: HDC,
    dpi: u32,
    tiles: preview::Tiles,
    hits: Vec<(Area, A)>,
    mouse: Pos,
    language: usize,
}
impl Frame<'_> {
    fn push(&mut self, r: Area, a: A) {
        self.hits.push((r, a))
    }
    fn button(&mut self, x: i32, y: i32, icon: &str, a: A, active: bool) {
        let r = Area(x, y, 32, 32);
        if active || r.has(self.mouse) {
            self.g.round(x, y, 32, 32, 7, self.c.hover)
        }
        self.g.icon(
            x + 6,
            y + 6,
            20,
            icon,
            if active && !matches!(a, A::View(_)) {
                self.c.accent
            } else {
                self.c.fg
            },
        );
        self.push(r, a);
    }
    fn railrow(
        &mut self,
        y: i32,
        icon: &str,
        name: &str,
        a: A,
        selected: bool,
        swatch: Option<u32>,
    ) {
        let name = if matches!(a, A::Favorite(_) | A::Drive(_)) {
            name
        } else {
            locale::translate(self.language, name)
        };
        let r = Area(9, y, 188, 30);
        if selected || r.has(self.mouse) {
            self.g.round(9, y, 188, 30, 7, self.c.hover)
        }
        if let Some(tint) = swatch {
            self.g.round(26, y + 9, 12, 12, 6, tint)
        } else {
            self.g.icon(
                23,
                y + 6,
                18,
                icon,
                if selected { self.c.accent } else { self.c.fg },
            )
        }
        self.g
            .text(51, y, 144, 30, name, 13, false, false, self.c.fg);
        self.push(r, a);
    }
    fn label(&self, y: i32, name: &str) {
        self.g.text(
            24,
            y,
            164,
            28,
            locale::translate(self.language, name),
            14,
            true,
            false,
            self.c.soft,
        )
    }
    fn line(&self, x: i32, y: i32, w: i32) {
        self.g.fill(x, y, w, 1, self.c.edge)
    }
    fn clip(&self, r: Area) -> i32 {
        unsafe {
            let saved = SaveDC(self.dc);
            let px = |n: i32| n * self.dpi as i32 / 96;
            let _ = IntersectClipRect(self.dc, px(r.0), px(r.1), px(r.0 + r.2), px(r.1 + r.3));
            saved
        }
    }
    fn unclip(&self, s: i32) {
        unsafe {
            let _ = RestoreDC(self.dc, s);
        }
    }
}
const SIDE: i32 = 208;
impl App {
    pub(super) fn draw(&mut self, dc: HDC) {
        let (w, h) = self.size();
        if w < 1 || h < 1 {
            return;
        }
        let (width, height) = (self.px(w) + 2, self.px(h) + 2);
        // One short-lived back buffer, never a bitmap per item.
        unsafe {
            let back = CreateCompatibleDC(Some(dc));
            let buffer = CreateCompatibleBitmap(dc, width, height);
            let old = SelectObject(back, buffer.into());
            let target = if buffer.0.is_null() || back.0.is_null() {
                dc
            } else {
                back
            };
            let g = Canvas::new(target, self.dpi);
            let c = palette(self.prefs.theme);
            let mut f = Frame {
                g: &g,
                c,
                dc: target,
                dpi: self.dpi,
                tiles: std::mem::take(&mut self.tiles),
                hits: std::mem::take(&mut self.hits),
                mouse: self.hover,
                language: self.prefs.language,
            };
            f.hits.clear();
            f.tiles.begin();
            self.frame(&mut f, w, h);
            if let Some(finder) = self.finder.as_ref() {
                f.hits.retain(|(_, a)| matches!(a, A::CancelEdit));
                finder.paint(&mut f, w, h, self.tab_height(), self.edit_left(w));
            }
            self.hits = f.hits;
            self.tiles = f.tiles;
            drop(g);
            if target == back {
                let _ = BitBlt(dc, 0, 0, width, height, Some(back), 0, 0, SRCCOPY);
            }
            SelectObject(back, old);
            let _ = DeleteObject(buffer.into());
            let _ = DeleteDC(back);
        }
        self.queue_tiles();
        self.sync_watches();
        self.painted = true;
        self.paint_count = self.paint_count.saturating_add(1);
    }
    fn frame(&mut self, f: &mut Frame, w: i32, h: i32) {
        let g = f.g;
        let c = f.c;
        if w < 50 || h < 50 {
            return;
        }
        let show = self.show_rail(w);
        let left = if show { SIDE } else { 0 };
        self.rail_bounds = Area::default();
        let bar = self.tab_height();
        let mut top = bar + 58;
        self.trash_pos = (21, bar + 27);
        g.fill(0, 0, w + 3, h + 3, c.bg);
        if bar > 0 {
            g.fill(0, 0, w, bar, c.rail);
            let n = self.tabs.len();
            let each = ((w - 46) / n as i32).clamp(110, 182);
            let cap = ((w - 46) / each).max(1) as usize;
            let skip = (self.tab + 1).saturating_sub(cap);
            for (j, t) in self.tabs.iter().enumerate().skip(skip).take(cap) {
                let x = 8 + (j - skip) as i32 * each;
                let r = Area(x, 0, each - 1, bar);
                if j == self.tab {
                    g.fill(x, 0, each - 1, bar, c.bg);
                    g.fill(x, bar - 3, each - 1, 3, c.accent);
                } else if r.has(f.mouse) {
                    g.fill(x, 0, each - 1, bar, c.hover)
                }
                g.fill(x + each - 1, 0, 1, bar, c.edge);
                g.text(
                    x + 14,
                    0,
                    each - 53,
                    bar - 2,
                    &t.pane().name(),
                    13,
                    false,
                    false,
                    if j == self.tab { c.fg } else { c.soft },
                );
                f.push(r, A::Tab(j));
                f.button(x + each - 42, 4, "close", A::CloseTab(j), false);
            }
            f.button(w - 40, 4, "plus", A::NewTab, false);
        }
        g.fill(0, bar, w + 3, 58, c.bar);
        f.push(Area(0, bar, w, 57), A::Drag);
        if show {
            g.fill(0, bar, SIDE, h - bar + 2, c.rail);
            g.fill(SIDE - 1, bar, 1, h - bar, c.edge);
            self.sidebar(f, h);
        }
        for (i, (color, a)) in [(0xff5e56, A::Close), (0xffbf3d, A::Min), (0x26c840, A::Max)]
            .into_iter()
            .enumerate()
        {
            let x = 21 + i as i32 * 24;
            let r = Area(x - 4, bar + 18, 23, 24);
            g.round(x, bar + 23, 14, 14, 7, color);
            f.push(r, a);
            if r.has(f.mouse) {
                g.text(
                    x,
                    bar + 22,
                    14,
                    15,
                    ["×", "−", "+"][i],
                    12,
                    true,
                    true,
                    0x28282c,
                )
            }
        }
        f.button(
            if show { SIDE - 44 } else { 96 },
            bar + 14,
            "sidebar",
            A::Sidebar,
            false,
        );
        let nav = if show { left + 12 } else { 134 };
        let p = self.pane();
        let tone = if self.prefs.theme == 0 {
            0x303135
        } else {
            c.rail
        };
        g.round(nav, bar + 13, 74, 35, 9, tone);
        g.fill(nav + 36, bar + 17, 1, 27, c.edge);
        for (x, icon, action, enabled) in [
            (
                nav + 2,
                "back",
                A::Back,
                p.title.is_some() || p.folder.can_back(),
            ),
            (nav + 39, "forward", A::Forward, p.folder.can_forward()),
        ] {
            if enabled {
                f.button(x, bar + 14, icon, action, false)
            } else {
                g.icon(
                    x + 6,
                    bar + 20,
                    20,
                    icon,
                    if self.prefs.theme == 0 {
                        0x76777b
                    } else {
                        c.soft
                    },
                )
            }
        }
        let view = p.view;
        let mut right = w - 14;
        let wide = w >= 820 && w - nav >= 580;
        for (icon, a, active, min) in [
            ("search", A::Search, p.folder.has_filter(), 0),
            ("more", A::More, false, 0),
            ("operations", A::Jobs, self.pending, 0),
            ("group", A::Groups, p.grouped && view == View::List, 413),
            ("sort", A::Sort, false, 450),
            ("tag", A::Tag, false, 820),
            ("share", A::Share, false, 820),
            ("new-folder", A::New, false, 820),
        ] {
            if w >= min && (min < 820 || wide) && self.prefs.button_visible(a) {
                right -= 37;
                f.button(right + 2, bar + 14, icon, a, active);
            }
        }
        if wide {
            right -= 137;
            g.round(right, bar + 13, 132, 35, 9, tone);
            for (i, (icon, v)) in [
                ("grid", View::Grid),
                ("list", View::List),
                ("columns", View::Columns),
                ("gallery", View::Gallery),
            ]
            .into_iter()
            .enumerate()
            {
                f.button(
                    right + 2 + i as i32 * 32,
                    bar + 14,
                    icon,
                    A::View(v),
                    view == v,
                );
            }
        }
        let xt = nav + 85;
        let title_width = (right - xt - 6).max(0);
        if title_width > 0 {
            g.text(xt, bar, title_width, 58, &p.name(), 14, true, false, c.fg);
            f.push(Area(xt, bar + 10, title_width.min(210), 38), A::Path);
        }
        f.line(left, top - 1, w - left);
        if let Some(kind) = self.editing {
            let x = self.edit_left(w);
            f.hits.retain(|(r, _)| r.1 < bar || r.1 >= top || r.0 < x);
            g.fill(x - 2, bar, w - x + 2, 57, c.bar);
            g.round(x, bar + 10, w - x - 13, 39, 10, c.accent);
            g.round(x + 2, bar + 12, w - x - 17, 35, 8, c.bg);
            g.icon(
                x + 10,
                bar + 20,
                19,
                match kind {
                    Edit::Search | Edit::IndexQuery | Edit::Commands => "search",
                    Edit::New => "new-folder",
                    Edit::Address => "folder",
                    Edit::Connect => "server",
                    _ => "edit",
                },
                c.soft,
            );
            if kind == Edit::Search {
                f.button(
                    w - 84,
                    bar + 14,
                    "sort",
                    A::FilterOptions,
                    p.folder.filter != model::Filter::default(),
                );
            }
            f.button(w - 49, bar + 14, "close", A::CancelEdit, false);
        }
        if self.pane().folder.has_filter()
            && (self.editing != Some(Edit::Search) || p.folder.filter != model::Filter::default())
        {
            g.fill(left, top, w - left, 35, c.bar);
            g.text(
                left + 14,
                top,
                w - left - 62,
                34,
                &p.folder
                    .filter_error()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        filters::summary(self.prefs.language, p.folder.filter, &p.folder.query)
                    }),
                14,
                false,
                false,
                c.fg,
            );
            f.push(Area(left, top, w - left - 46, 34), A::FilterOptions);
            f.button(w - 41, top, "close", A::ClearFilter, false);
            top += 35;
        }
        let foot = if self.prefs.status { 64 } else { 37 };
        let bot = h - foot;
        let body = self.terminal_layout(Area(left, top, w - left, (bot - top).max(0)), g);
        let prefs = &self.prefs;
        let t = &mut self.tabs[self.tab];
        if let Some(second) = &mut t.right {
            let (a, b) = split(body);
            g.fill(left, top, w - left, body.3, c.edge);
            pane(f, &mut t.left, a, 0, prefs, Some(t.side == 0));
            pane(f, second, b, 1, prefs, Some(t.side == 1));
        } else {
            pane(f, &mut t.left, body, 0, prefs, None)
        }
        self.footer(f, left, w, bot, h);
        if self.tooltip && self.drag.is_none() && self.editing.is_none() {
            let act = self.hit(f.mouse);
            if !matches!(
                act,
                A::Body(_) | A::Drag | A::Empty | A::Item(..) | A::Scroll(_) | A::Parent(..)
            ) {
                let mut label = accessible::name(self, act);
                let shortcut = match act {
                    A::Sidebar => "F9",
                    A::Search => "Ctrl+F",
                    A::View(View::Columns) => "F4",
                    A::Jobs => "Ctrl+J",
                    A::Path => "Ctrl+L",
                    A::Preview => "Space",
                    A::New => "Ctrl+Shift+N",
                    _ => "",
                };
                if !shortcut.is_empty() {
                    label.push_str(&format!(" ({shortcut})"))
                }
                let width = (g.text_width(&label, 13, false) + 20).min(w - 12);
                let x = (f.mouse.0 - width / 2).clamp(6, w - width - 6);
                let y = if f.mouse.1 + 60 > h {
                    f.mouse.1 - 40
                } else {
                    f.mouse.1 + 22
                };
                if !label.is_empty() {
                    g.round(x, y, width, 30, 8, 0x111215);
                    g.text(x + 7, y, width - 14, 30, &label, 13, false, true, 0xf7f8fa)
                }
            }
        }
        if let Some(d) = &self.drag {
            if !d.scroll && !d.files {
                let Area(x, y, w, h) = Area::between(d.start, d.at);
                let saved = f.clip(self.pane().body);
                g.fill(x, y, w, 1, c.accent);
                g.fill(x, y + h, w, 1, c.accent);
                g.fill(x, y, 1, h, c.accent);
                g.fill(x + w, y, 1, h, c.accent);
                f.unclip(saved);
            } else if d.files && (d.start.0 - d.at.0).abs() + (d.start.1 - d.at.1).abs() > 7 {
                g.round(d.at.0 + 8, d.at.1 + 6, 94, 28, 8, c.select);
                g.text(
                    d.at.0 + 8,
                    d.at.1 + 6,
                    94,
                    28,
                    &format!("{} selected", self.pane().folder.selected.len()),
                    13,
                    true,
                    true,
                    0xffffff,
                )
            }
        }
        if !self.returning.is_empty() {
            let paths = std::mem::take(&mut self.returning);
            self.flights(&paths, &f.hits, true);
        }
        for m in &self.animation {
            let k = (m.start.elapsed().as_secs_f32() / 0.36).min(1.);
            let t = k * k * (3. - 2. * k);
            let lerp = |a: i32, b: i32| a + ((b - a) as f32 * t) as i32;
            let size = lerp(
                if m.from == self.trash_pos { 22 } else { 64 },
                if m.from == self.trash_pos { 64 } else { 22 },
            );
            let x = lerp(m.from.0, m.to.0);
            let y = lerp(m.from.1, m.to.1) - (260. * t * (1. - t)) as i32;
            g.file(x - size / 2, y - size / 2, size, &m.name, m.dir, c.accent)
        }
    }
    fn sidebar(&mut self, f: &mut Frame, h: i32) {
        let g = f.g;
        let c = f.c;
        let space = self.pane().space;
        let bottom = if h >= 460 && space.is_some() {
            h - 118
        } else {
            h - 4
        };
        let start = 58 + self.tab_height();
        let height = (bottom - start).max(0);
        let content = 357 + (self.drives.len() + self.prefs.pins.len() + TAGS.len()) as i32 * 30;
        self.rail_bounds = Area(0, start, SIDE - 1, height);
        self.rail_max = (content - height).max(0);
        self.rail_offset = self.rail_offset.clamp(0, self.rail_max);
        let mut y = start - self.rail_offset;
        let first = f.hits.len();
        let save = f.clip(self.rail_bounds);
        f.railrow(y, "recent", "Recents", A::Places(0), false, None);
        y += 30;
        f.railrow(y, "shared", "Shared", A::Places(1), false, None);
        y += 38;
        f.label(y, "Favorites");
        y += 28;
        f.railrow(y, "app", "Applications", A::Places(2), false, None);
        y += 30;
        f.railrow(y, "star", "Starred", A::Label(7), false, None);
        y += 34;
        for (i, p) in self.prefs.pins.iter().enumerate() {
            f.railrow(
                y,
                "folder",
                &basename(p),
                A::Favorite(i),
                *p == self.pane().folder.path,
                None,
            );
            y += 30
        }
        f.label(y, "Locations");
        y += 28;
        f.railrow(
            y,
            "home",
            "Home",
            A::Home,
            self.pane().folder.path == self.home,
            None,
        );
        y += 30;
        for (i, d) in self.drives.iter().enumerate() {
            f.railrow(
                y,
                "drive",
                &format!(
                    "{}   {}",
                    locale::translate(self.prefs.language, "File System"),
                    d.display()
                ),
                A::Drive(i),
                self.pane().folder.path == *d,
                None,
            );
            y += 30
        }
        self.trash_pos = (32, (y + 15).clamp(start, bottom.max(start)));
        f.railrow(y, "trash", "Trash", A::TrashBin, false, None);
        y += 30;
        f.railrow(y, "server", "Connect to Server", A::Connect, false, None);
        y += 34;
        f.line(16, y, SIDE - 32);
        y += 3;
        f.railrow(y, "pin", "Pin Folder", A::Pin, false, None);
        y += 36;
        f.label(y, "Tags");
        y += 28;
        for (i, (n, tint)) in TAGS.iter().enumerate() {
            f.railrow(y, "", n, A::Label(i), false, Some(*tint));
            y += 30
        }
        f.unclip(save);
        for (r, _) in &mut f.hits[first..] {
            let end = (r.1 + r.3).min(bottom);
            r.1 = r.1.max(start);
            r.3 = (end - r.1).max(0);
        }
        f.hits.retain(|(r, _)| r.3 > 0);
        if self.rail_max > 0 && self.rail_bounds.has(f.mouse) {
            let len = (height * height / content).max(16);
            g.round(
                SIDE - 8,
                start + (height - len) * self.rail_offset / self.rail_max,
                5,
                len,
                3,
                c.soft,
            );
        }
        if let Some((total, free)) = space
            && h >= 460
        {
            f.line(0, bottom, SIDE);
            g.text(
                19,
                bottom + 5,
                171,
                26,
                locale::translate(self.prefs.language, "Drive Storage"),
                14,
                true,
                false,
                c.fg,
            );
            for (i, (s, v)) in [
                ("Total", total),
                ("Used", total.saturating_sub(free)),
                ("Free", free),
            ]
            .into_iter()
            .enumerate()
            {
                let y = bottom + 30 + i as i32 * 20;
                g.text(
                    19,
                    y,
                    98,
                    20,
                    locale::translate(self.prefs.language, s),
                    13,
                    false,
                    false,
                    c.fg,
                );
                let bytes = fmt_bytes(v);
                let width = g.text_width(&bytes, 13, false).min(100);
                g.text(
                    SIDE - 16 - width,
                    y,
                    width + 2,
                    20,
                    &bytes,
                    13,
                    false,
                    false,
                    c.fg,
                );
            }
            g.round(19, h - 20, 170, 6, 3, c.hover);
            if total != 0 {
                g.round(
                    19,
                    h - 20,
                    ((total.saturating_sub(free) as f64 / total as f64) * 170.) as i32,
                    6,
                    3,
                    c.accent,
                )
            }
        }
    }
    fn footer(&self, f: &mut Frame, left: i32, w: i32, y: i32, h: i32) {
        let g = f.g;
        let c = f.c;
        let p = self.pane();
        g.fill(left, y, w - left, h - y + 2, c.bar);
        f.line(left, y, w - left);
        f.button(left + 8, y + 2, "up", A::Up, false);
        f.button(left + 46, y + 2, "down", A::Down, false);
        let select = locale::translate(self.prefs.language, "Select");
        let select_width = if w - left >= 440 {
            (g.text_width(select, 13, false) + 35).min(115)
        } else {
            32
        };
        let sx = w - select_width - 20;
        let region = Area(sx, y + 2, select_width, 32);
        if region.has(f.mouse) {
            g.round(sx, y + 2, select_width, 32, 7, c.hover)
        }
        if select_width > 32 {
            g.text(
                sx + 4,
                y + 1,
                select_width - 27,
                34,
                select,
                13,
                false,
                false,
                c.fg,
            )
        }
        g.icon(sx + select_width - 23, y + 10, 16, "down", c.fg);
        f.push(region, A::Select);
        f.button(sx - 34, y + 2, "eye", A::Preview, p.show_preview);
        f.button(sx - 70, y + 2, "edit", A::Path, false);
        let mut x = left + 84;
        let end = sx - 75;
        let mut crumbs = Vec::new();
        let mut room = end - x;
        for path in p.folder.path.ancestors() {
            let name = basename(path);
            let width = (g.text_width(&name, 13, crumbs.is_empty()) + 5).min(180);
            if !crumbs.is_empty() && room < width + 15 {
                break;
            }
            let width = width.min(room.max(0));
            crumbs.push((name, width));
            room -= width + 16;
            if room <= 0 {
                break;
            }
        }
        for (i, (name, width)) in crumbs.into_iter().enumerate().rev() {
            let r = Area(x, y, width, 36);
            if r.has(f.mouse) {
                g.round(x - 3, y + 3, width + 6, 30, 6, c.hover)
            }
            g.text(
                x,
                y,
                width,
                36,
                &name,
                13,
                i == 0,
                false,
                if i == 0 { c.fg } else { c.soft },
            );
            f.push(r, A::Crumb(i));
            x += width;
            if i > 0 {
                g.icon(x, y + 12, 12, "chevron", c.soft);
                x += 16
            }
        }
        if self.prefs.status {
            let n = p.folder.len();
            let sel = p.folder.selected.len();
            let tr = |s: &'static str| locale::translate(self.prefs.language, s);
            let free = p
                .space
                .filter(|_| p.title.is_none())
                .map(|(_, free)| fmt_bytes(free));
            let mut s = locale::status(self.prefs.language, n, sel, free.as_deref());
            if !self.message.is_empty() {
                s = self.message.clone()
            }
            let slider = w - left >= 440;
            let undo = slider && !self.undo.is_empty() && !self.pending;
            let margin = if undo {
                226
            } else if slider {
                162
            } else {
                10
            };
            let centered = w - left >= 2 * margin + g.text_width(&s, 13, false);
            g.text(
                left + 4,
                h - 32,
                w - left - if centered { 8 } else { margin + 4 },
                30,
                &s,
                13,
                false,
                true,
                c.soft,
            );
            if undo {
                let region = Area(w - 222, h - 30, 56, 25);
                if region.has(f.mouse) {
                    g.round(region.0, region.1, 56, 25, 6, c.hover)
                }
                g.text(
                    region.0,
                    region.1,
                    56,
                    25,
                    tr("Undo"),
                    13,
                    true,
                    true,
                    c.accent,
                );
                f.push(region, A::Restore);
            }
            if slider {
                g.icon(w - 153, h - 23, 15, "grid", c.soft);
                g.round(w - 128, h - 19, 82, 4, 2, c.hover);
                let x = w - 128 + (self.zoom() - 68) * 82 / 40;
                g.round(w - 128, h - 19, x - (w - 128), 4, 2, c.accent);
                g.round(
                    x - 7,
                    h - 24,
                    14,
                    14,
                    7,
                    if self.prefs.theme == 1 {
                        0xffffff
                    } else {
                        c.fg
                    },
                );
                g.icon(w - 29, h - 25, 19, "grid", c.soft);
                f.push(Area(w - 160, h - 31, 31, 29), A::Zoom(-1));
                f.push(Area(w - 129, h - 31, 94, 29), A::Zoom(0));
                f.push(Area(w - 35, h - 31, 32, 29), A::Zoom(1))
            }
        }
    }
}
fn split(Area(x, y, w, h): Area) -> (Area, Area) {
    if w >= 820 {
        (
            Area(x, y, w / 2 - 1, h),
            Area(x + w / 2 + 1, y, w - w / 2 - 1, h),
        )
    } else {
        (
            Area(x, y, w, h / 2 - 1),
            Area(x, y + h / 2 + 1, w, h - h / 2 - 1),
        )
    }
}

mod content;
use content::pane;

impl commands::Finder {
    fn paint(&self, f: &mut Frame, w: i32, h: i32, bar: i32, left: i32) {
        let x = left.min(w - 344).max(6);
        let y = bar + 52;
        let width = (w - x - 14).min(620);
        let rows = ((h - y - 60) / 34).clamp(1, 10) as usize;
        let start = (self.cursor + 1).saturating_sub(rows);
        let hh = 45 + 34 * rows.min(self.items.len()).max(1) as i32;
        let c = f.c;
        let g = f.g;
        g.round(x + 1, y + 4, width, hh, 11, c.edge);
        g.round(x, y, width, hh, 11, c.edge);
        g.round(x + 1, y + 1, width - 2, hh - 2, 10, c.bar);
        let heading;
        let title = if let Some((name, names)) = &self.archive {
            heading = format!("{name}    {} / {}", self.items.len(), names.len());
            heading.as_str()
        } else if self.shortcuts {
            "Keyboard shortcuts"
        } else {
            "Find a command…"
        };
        g.text(
            x + 16,
            y + 4,
            width - 32,
            30,
            locale::translate(f.language, title),
            13,
            true,
            false,
            c.soft,
        );
        if self.items.is_empty() {
            g.text(
                x + 18,
                y + 36,
                width - 36,
                31,
                locale::translate(f.language, "No matching items"),
                13,
                false,
                false,
                c.soft,
            );
        }
        for (i, &(_, _, key)) in self.items.iter().enumerate().skip(start).take(rows) {
            let label = self.label(i).unwrap_or_default();
            let ry = y + 34 + (i - start) as i32 * 34;
            let r = Area(x + 6, ry, width - 12, 33);
            let active = i == self.cursor;
            if active || r.has(f.mouse) {
                g.round(
                    r.0,
                    r.1,
                    r.2,
                    r.3,
                    6,
                    if active { c.select } else { c.hover },
                )
            }
            let extent = g.text_width(key, 13, false) + 8;
            g.text(
                x + 17,
                ry,
                width - 40 - extent,
                33,
                label,
                14,
                false,
                false,
                if active { 0xffffff } else { c.fg },
            );
            g.text(
                x + width - extent - 14,
                ry,
                extent,
                33,
                key,
                13,
                false,
                false,
                if active { 0xffffff } else { c.soft },
            );
            f.push(r, A::Command(i));
        }
    }
}
