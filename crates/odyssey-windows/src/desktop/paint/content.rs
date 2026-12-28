use super::*;

const HEADER: i32 = 38;
const INSET: i32 = 13;
const SCROLL: i32 = 14;

pub(super) fn pane(
    f: &mut Frame,
    p: &mut Pane,
    area: Area,
    side: usize,
    prefs: &Preferences,
    active: Option<bool>,
) {
    let z = p.zoom;
    let g = f.g;
    let original = f.c;
    if p.title.is_none()
        && let Some(style) = prefs.style(&p.folder.path)
    {
        f.c.bg = style.background(f.c.bg, f.c.accent);
        f.c.bar = style.background(f.c.bar, f.c.accent);
    }
    let c = f.c;
    let Area(mut x, mut y, mut w, mut h) = area;
    let whole = f.clip(area);
    g.fill(x, y, w, h, c.bg);
    f.push(area, A::Body(side));
    if let Some(on) = active {
        g.fill(x, y, w, 32, if on { c.rail } else { c.bar });
        if on {
            g.fill(x, y, w, 2, c.accent)
        }
        g.text(x + 14, y, w - 30, 32, &p.name(), 14, true, false, c.fg);
        y += 32;
        h -= 32;
    }
    for column in &mut p.ancestors {
        column.body = Area::default();
    }
    if p.view == View::Columns && w >= 560 {
        let n = (((w / 280) - 1).min(3) as usize).min(p.ancestors.len());
        let col = (w / (n as i32 + 1) - 1).min(416);
        for depth in p.ancestors.len() - n..p.ancestors.len() {
            parent(f, p, Area(x, y, col, h), side, depth, prefs);
            g.fill(x + col, y, 1, h, c.edge);
            x += col + 1;
            w -= col + 1;
        }
    }
    let gallery = p.view == View::Gallery;
    if (p.show_preview || gallery) && h > 175 {
        let ph = if gallery {
            (h - z - 100).max(55)
        } else {
            (h * 37 / 100).clamp(98, 330)
        };
        let py = if gallery { y } else { y + h - ph };
        let offset = if gallery {
            6
        } else {
            f.line(x, py, w);
            g.text(
                x + 15,
                py + 4,
                w - 65,
                34,
                locale::translate(prefs.language, "Preview"),
                15,
                true,
                false,
                c.fg,
            );
            f.button(x + w - 40, py + 4, "close", A::PreviewClose, false);
            42
        };
        if let Some(prev) = &p.preview {
            prev.paint(
                g,
                f.dc,
                f.dpi,
                (x + 17, py + offset, w - 34, ph - offset - 8),
                c.fg,
                c.soft,
                c.accent,
            )
        } else {
            g.text(
                x + 6,
                py + offset,
                w - 12,
                ph - offset - 8,
                if p.current().is_none() {
                    locale::translate(prefs.language, "Select a file to preview")
                } else {
                    locale::translate(prefs.language, "Loading preview…")
                },
                13,
                false,
                true,
                c.fg,
            )
        }
        if gallery {
            y += ph;
        }
        h -= ph;
    }

    let grid = matches!(p.view, View::Grid | View::Gallery);
    let group_width = if p.grouped && p.view == View::List && w >= 340 {
        104
    } else {
        0
    };
    if !grid {
        if group_width > 0 {
            g.text(
                x + 10,
                y,
                group_width - 12,
                HEADER,
                locale::translate(prefs.language, "Group"),
                14,
                true,
                false,
                c.soft,
            );
            x += group_width;
            w -= group_width;
        }
        list_header(
            f,
            Area(x, y, w, HEADER),
            p.folder.sort,
            p.folder.reverse,
            side,
        );
        y += HEADER;
        h -= HEADER;
    }
    h = h.max(0);
    let old_body = p.body;
    let old_cols = p.cols;
    let cols = if grid && !gallery {
        grid_columns(w, z)
    } else {
        1
    };
    p.cols = cols as usize;
    let row = p.row(z);
    let cell = if gallery {
        row
    } else {
        (w - 2 * INSET - SCROLL) / cols
    };
    let pad = if gallery {
        0
    } else if grid {
        6
    } else {
        4
    };
    let body = if gallery {
        Area(x + INSET, y, w - 2 * INSET, (h - SCROLL).max(0))
    } else {
        Area(x, y, w, h)
    };
    p.body = body;
    if (old_body != body || old_cols != p.cols)
        && let Some(i) = p.current()
    {
        p.ensure(i, z);
    }
    let selected = &p.folder.selected;
    let clip = f.clip(if gallery {
        body
    } else {
        Area(x - group_width, y, w + group_width, h)
    });
    let len = p.folder.len();
    let extent = if gallery { body.2 } else { h };
    let full = i32::try_from(len.div_ceil(p.cols))
        .unwrap_or(i32::MAX)
        .saturating_mul(row)
        .saturating_add(2 * pad);
    p.max = (full - extent).max(0);
    p.scroll = p.scroll.clamp(0, p.max);
    let first = ((p.scroll - pad).max(0) / row) as usize * p.cols;
    let end = (first + ((extent.max(0) / row + 3) * cols) as usize).min(len);
    if len == 0 {
        g.text(
            x + 8,
            y,
            w - 16,
            h,
            locale::translate(
                prefs.language,
                if p.folder.query.is_empty() {
                    "This folder is empty"
                } else {
                    "No matching items"
                },
            ),
            14,
            false,
            true,
            c.soft,
        )
    }
    for i in first..end {
        let pos = i as i64;
        let yy = if gallery {
            y
        } else {
            y + pad + (pos / i64::from(cols) * i64::from(row) - i64::from(p.scroll)) as i32
        };
        if yy >= y + h || yy + row <= y {
            continue;
        }
        let Some(entry) = p.folder.get(i) else {
            continue;
        };
        if group_width > 0 {
            let key = group_label(entry, p.folder.sort);
            let prev = if yy >= y + row {
                i.checked_sub(1)
                    .and_then(|j| p.folder.get(j))
                    .map(|e| group_label(e, p.folder.sort))
            } else {
                None
            };
            if prev.as_ref() != Some(&key) {
                g.text(
                    x - group_width + 10,
                    yy,
                    group_width - 12,
                    row,
                    &key,
                    13,
                    true,
                    false,
                    c.soft,
                );
                f.line(x - group_width, yy, w + group_width);
            }
        }
        let style = prefs.decoration(&p.folder, i, entry.dir);
        let name = entry.display(p.folder.extensions);
        let on = selected.contains(&i);
        let focused = p.folder.focus == Some(i) && active != Some(false);
        let tag = if prefs.tags.is_empty() {
            None
        } else {
            let path = p.folder.item(i);
            prefs.tags.iter().find(|(v, _)| *v == path).map(|(_, i)| *i)
        };
        if grid {
            let xx = if gallery {
                body.0 + (pos * i64::from(cell) - i64::from(p.scroll)) as i32
            } else {
                x + INSET + (i % p.cols) as i32 * cell
            };
            let icon = if gallery {
                [64, 96, 104, 112, 120, 128][Pane::zoom_index(z)].min((body.3 - 66).max(20))
            } else {
                z - 4
            };
            let top = if gallery {
                yy + (body.3 - icon - 18).max(0) / 2
            } else {
                yy + 22
            };
            let cx = xx + cell / 2;
            let r = Area(xx + 6, top - 7, cell - 12, icon + 47);
            let label_y = top + icon + 14;
            if focused && !on {
                g.round(r.0, r.1, r.2, r.3, 8, c.fg);
                g.round(r.0 + 2, r.1 + 2, r.2 - 4, r.3 - 4, 6, c.bg)
            }
            if on || (r.has(f.mouse) && body.has(f.mouse)) {
                g.round(
                    cx - icon / 2 - 6,
                    top - 6,
                    icon + 12,
                    icon + 12,
                    9,
                    if on { c.hover } else { c.rail },
                )
            }
            if let Some(style) = style {
                style.paint(g, Area(cx - icon / 2, top, icon, icon), c.accent)
            } else if entry.dir
                || entry.size == 0
                || !f.tiles.paint(
                    f.dc,
                    f.dpi,
                    (cx - icon / 2, top, icon, icon),
                    &p.folder.path,
                    entry.name,
                )
            {
                g.file(cx - icon / 2, top, icon, &name, entry.dir, c.accent);
            }
            if let Some(j) = tag {
                g.round(
                    cx + icon / 2 - 10,
                    top + icon - 10,
                    13,
                    13,
                    7,
                    TAGS.get(j).map_or(0xffc841, |t| t.1),
                )
            }
            if on {
                let nw = (g.text_width(&name, 13, false) + 10).clamp(24, cell - 12);
                g.round(cx - nw / 2, label_y, nw, 22, 5, c.select)
            }
            g.text(
                xx + 9,
                label_y,
                cell - 18,
                22,
                &name,
                13,
                false,
                true,
                if on { 0xffffff } else { c.fg },
            );
            hit(f, r, body, A::Item(side, i));
        } else {
            let r = Area(x + INSET, yy, w - 45, row);
            let state = RowState {
                style,
                selected: on,
                focused: focused && !on,
                odd: i % 2 == 1,
                tag,
            };
            list_item(f, r, entry, &name, state);
            hit(f, r, body, A::Item(side, i));
        }
    }
    f.unclip(clip);
    if p.max > 0 {
        if gallery {
            let track = Area(body.0, y + h - SCROLL, body.2, SCROLL);
            let (offset, size) = thumb(track.2, p.max, p.scroll);
            g.fill(track.0, track.1, track.2, track.3, c.bar);
            g.round(track.0 + offset, track.1 + 3, size, 8, 4, c.soft);
            f.push(track, A::Scroll(side))
        } else {
            let bar = vertical_scroll(f, body, p.max, p.scroll);
            f.push(bar, A::Scroll(side));
        }
    }
    f.c = original;
    f.unclip(whole);
}

// Keep selection, hit testing and accessible bounds within the same clip
// as the pixels. In Gallery, partial tiles can occur at either horizontal edge.
fn hit(f: &mut Frame, r: Area, body: Area, action: A) {
    let x = r.0.max(body.0);
    let y = r.1.max(body.1);
    let right = (r.0 + r.2).min(body.0 + body.2);
    let bottom = (r.1 + r.3).min(body.1 + body.3);
    if x < right && y < bottom {
        f.push(Area(x, y, right - x, bottom - y), action)
    }
}

fn grid_columns(width: i32, zoom: i32) -> i32 {
    ((width - 2 * INSET - SCROLL) / (zoom + 40)).clamp(1, 24)
}

fn thumb(extent: i32, max: i32, scroll: i32) -> (i32, i32) {
    let length = (extent - 6).max(0);
    let size = ((length as i64 * extent as i64 / (max as i64 + extent as i64).max(1)) as i32)
        .max(24)
        .min(length);
    let offset = 3 + (scroll as i64 * (length - size) as i64 / max.max(1) as i64) as i32;
    (offset, size)
}

fn vertical_scroll(f: &Frame, body: Area, max: i32, scroll: i32) -> Area {
    let bar = Area(body.0 + body.2 - 31, body.1, SCROLL, body.3);
    let (offset, size) = thumb(body.3, max, scroll);
    f.g.fill(bar.0, bar.1, bar.2, bar.3, f.c.bar);
    f.g.round(bar.0 + 3, bar.1 + offset, 8, size, 4, f.c.soft);
    bar
}

fn parent(f: &mut Frame, p: &mut Pane, area: Area, side: usize, depth: usize, prefs: &Preferences) {
    let row = p.row(p.zoom);
    let (parents, next) = p.ancestors.split_at_mut(depth + 1);
    let column = &mut parents[depth];
    let folder = &column.folder;
    let current = next
        .first()
        .map_or(&p.folder.path, |n| &n.folder.path)
        .file_name();
    let Area(x, y, w, h) = area;
    let body = Area(x, y, w, h.max(0));
    column.body = body;
    let len = folder.len();
    let full = i32::try_from(len)
        .unwrap_or(i32::MAX)
        .saturating_mul(row)
        .saturating_add(8);
    column.max = (full - body.3).max(0);
    column.scroll = column.scroll.clamp(0, column.max);
    let first = ((column.scroll - 4).max(0) / row) as usize;
    let end = (first + (body.3 / row + 2) as usize).min(len);
    let saved = f.clip(body);

    for i in first..end {
        let Some(entry) = folder.get(i) else { continue };
        let yy = y + 4 + (i as i64 * i64::from(row) - i64::from(column.scroll)) as i32;
        let r = Area(x + INSET, yy, w - 45, row);
        let state = RowState {
            selected: if folder.selected.is_empty() {
                entry.dir && Some(entry.name) == current
            } else {
                folder.selected.contains(&i)
            },
            focused: false,
            odd: i % 2 == 1,
            tag: None,
            style: prefs.decoration(folder, i, entry.dir),
        };
        list_item(f, r, entry, &entry.display(folder.extensions), state);
        if entry.dir {
            f.g.icon(x + w - 50, yy + (row - 16) / 2, 16, "forward", f.c.soft)
        }
        hit(f, r, body, A::Parent(side, depth, i));
    }
    if column.max > 0 {
        vertical_scroll(f, body, column.max, column.scroll);
    }
    f.unclip(saved);
}

fn list_cols(w: i32) -> [(&'static str, i32, i32); 4] {
    // Widths include the gaps after each heading. Keep the hidden Kind
    // index so Modified remains sort action 3 in every pane.
    let size = if w >= 265 { 88 } else { 0 };
    let date = if w >= 455 { 144 } else { 0 };
    let name = w - size - date;
    [
        ("Name", 0, name),
        ("Size", name, size),
        ("Kind", name + size, 0),
        ("Modified", name + size, date),
    ]
}

fn list_header(f: &mut Frame, area: Area, sort: Sort, reverse: bool, side: usize) {
    let Area(x, y, w, h) = area;
    let g = f.g;
    let c = f.c;
    let labels = list_cols(w - 45);
    for (idx, (key, start, width)) in labels.into_iter().enumerate() {
        if width <= 0 {
            continue;
        }
        let r = Area(x + INSET + start, y, width, h);
        let indent = if idx == 0 { 48 } else { 0 };
        let label = locale::translate(f.language, key);
        let width = width - indent - 5;
        if r.has(f.mouse) {
            g.round(r.0, y + 2, r.2, h - 5, 6, c.bar)
        }
        let active = sort == [Sort::Name, Sort::Size, Sort::Type, Sort::Modified][idx];
        g.text(
            r.0 + indent,
            y + 2,
            width - if active { 16 } else { 0 },
            h,
            label,
            14,
            true,
            false,
            c.soft,
        );
        if active && width >= 18 {
            let left = (g.text_width(label, 14, true) + 4).min(width - 14);
            g.text(
                r.0 + indent + left,
                y + 2,
                14,
                h,
                if reverse { "↓" } else { "↑" },
                14,
                true,
                true,
                c.soft,
            );
        }
        f.push(r, A::Header(side, idx));
    }
    f.line(x + INSET + 16, y + h - 1, w - 78)
}

struct RowState {
    style: Option<appearance::Style>,
    selected: bool,
    focused: bool,
    odd: bool,
    tag: Option<usize>,
}

fn list_item(f: &Frame, r: Area, entry: model::EntryRef<'_>, name: &str, state: RowState) {
    let Area(x, y, w, h) = r;
    let c = f.c;
    let g = f.g;
    let fill = if state.selected {
        c.select
    } else if r.has(f.mouse) {
        c.rail
    } else if state.odd {
        c.bar
    } else {
        c.bg
    };
    if state.focused {
        g.round(x, y, w, h, 6, c.fg);
        g.round(x + 2, y + 2, w - 4, h - 4, 4, fill);
    } else if fill != c.bg {
        g.round(x, y, w, h, 6, fill);
    }
    let fg = if state.selected { 0xffffff } else { c.fg };
    let soft = if state.selected { fg } else { c.soft };
    let columns = list_cols(w);
    let icon = h - 14;
    if let Some(style) = state.style {
        style.paint(g, Area(x + 16, y + 7, icon, icon), c.accent)
    } else {
        g.file(
            x + 16,
            y + 7,
            icon,
            name,
            entry.dir,
            if entry.dir { c.accent } else { soft },
        );
    }
    g.text(
        x + 28 + icon,
        y,
        columns[0].2 - 46 - icon,
        h,
        name,
        13,
        false,
        false,
        fg,
    );
    if let Some(j) = state.tag {
        g.round(
            x + columns[0].2 - 15,
            y + (h - 10) / 2,
            10,
            10,
            5,
            TAGS.get(j).map_or(0xffc841, |t| t.1),
        )
    }
    if columns[1].2 > 0 {
        let size = (!entry.dir).then(|| fmt_bytes(entry.size));
        g.text(
            x + columns[1].1,
            y,
            columns[1].2 - 6,
            h,
            size.as_deref().unwrap_or("—"),
            13,
            false,
            false,
            soft,
        )
    }
    if columns[3].2 > 0 {
        g.text(
            x + columns[3].1,
            y,
            columns[3].2 - 6,
            h,
            &date(entry.modified),
            13,
            false,
            false,
            soft,
        )
    }
}
fn group_label(entry: model::EntryRef<'_>, sort: Sort) -> String {
    if entry.dir {
        return "Folders".into();
    }
    match sort {
        Sort::Type => Path::new(entry.name)
            .extension()
            .map_or("Files".into(), |ext| ext.to_string_lossy().to_uppercase()),
        Sort::Name => entry
            .display(true)
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default(),
        Sort::Size => match entry.size {
            0 => "Empty",
            1..=999_999 => "< 1 MB",
            1_000_000..=999_999_999 => "1–999 MB",
            _ => "≥ 1 GB",
        }
        .into(),
        Sort::Modified => date(entry.modified),
    }
}
fn date(sec: u64) -> String {
    if sec == 0 {
        return "—".into();
    }
    let value = sec.saturating_add(11644473600).saturating_mul(10_000_000);
    let ft = FILETIME {
        dwLowDateTime: value as u32,
        dwHighDateTime: (value >> 32) as u32,
    };
    let mut local = FILETIME::default();
    let mut st = SYSTEMTIME::default();
    unsafe {
        use windows::Win32::{
            Storage::FileSystem::FileTimeToLocalFileTime, System::Time::FileTimeToSystemTime,
        };
        if FileTimeToLocalFileTime(&ft, &mut local).is_err()
            || FileTimeToSystemTime(&local, &mut st).is_err()
        {
            return "—".into();
        }
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS[usize::from(st.wMonth) - 1];
    format!("{month} {}, {}", st.wDay, st.wYear)
}
#[test]
fn split_and_columns_cover_viewport() {
    for w in [360, 540, 780, 1024, 1366, 2048] {
        let (a, b) = split(Area(0, 0, w, 500));
        assert!(!a.clips(b));
        assert_eq!(b.0 + b.2, w);
        assert_eq!(b.1 + b.3, 500);
        assert_eq!(list_cols(w).iter().map(|col| col.2).sum::<i32>(), w);
    }
}

#[test]
fn desktop_layout_matches_gtk_spacing() {
    assert_eq!(grid_columns(1140 - 208, 76), 7);
    assert_eq!(grid_columns(949 - 208, 76), 6);
    assert_eq!(grid_columns(1140, 76), 9);
    let columns = list_cols(1140 - 208 - 45);
    assert_eq!(columns[2].2, 0);
    assert_eq!(columns[1].1 + 208 + INSET, 876);
    assert_eq!(columns[3].1 + 208 + INSET, 964);
    assert_eq!(list_cols(450 - 45)[3].2, 0);
}

#[test]
fn thumb_reaches_both_edges_in_gallery_and_list() {
    for extent in [32, 44, 116, 300, 768, 1140] {
        for max in [1, 35, 480, 335409, i32::MAX] {
            let (left, size) = thumb(extent, max, 0);
            let (right, other) = thumb(extent, max, max);
            assert_eq!(left, 3);
            assert_eq!(size, other);
            assert!(size >= 24);
            assert_eq!(right + size, extent - 3);
        }
    }
}
