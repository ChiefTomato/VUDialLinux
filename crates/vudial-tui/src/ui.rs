//! Drawing.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color as TuiColor, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Row, Table, TableState, Wrap};

use vudial_core::color::color_at;

use crate::app::{App, ColorPreview, Mode, ZoneEdit};
use crate::form::{self, Form};

const LIST_KEYS: &str = "↑/↓ select · Enter edit · w swap config (mark, then target) · x remove config · s daemon settings · p provision · r reload config · q quit";
const FORM_KEYS: &str = "↑/↓ field · ←/→ choose · type to edit · Ctrl-U clear · Enter save · Esc cancel";
const ZONE_LIST_KEYS: &str = "↑/↓ select · Enter edit · a add · d delete · J/K move down/up · Esc back to dial";
const ZONE_FORM_KEYS: &str = "↑/↓ field · ←/→ colour presets · type to edit · Ctrl-U clear · Enter apply · Esc cancel";
const ZONE_LIST_HELP: &str = "Zones recolour the base backlight. above X = values > X, below X = values < X, \
both = a band. Fade = blend width inside the zone, in the source's unit; 0 = hard switch. \
Zones apply top to bottom: a lower zone wins where zones overlap.";

/// 24-bit colour support as announced by the terminal (`COLORTERM`).
fn truecolor() -> bool {
    std::env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit")
}

pub fn draw(f: &mut Frame, app: &App) {
    let editing_dial = matches!(app.mode, Mode::EditDial { .. });
    let strip = editing_dial && truecolor();
    let footer_height = if editing_dial { 12 } else { 5 };
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(footer_height),
    ])
    .areas(f.area());

    f.render_widget(Line::from(vec!["vudial ".bold(), Span::raw(app.hub_line())]), header);

    match &app.mode {
        Mode::EditDial { uid, form, zones: None } => draw_form(f, body, &format!(" Dial {uid} "), form),
        Mode::EditDial { uid, form, zones: Some(z) } => match &z.editing {
            Some(ed) => draw_form(f, body, &format!(" Dial {uid} · zone {} ", z.selected + 1), &ed.form),
            None => draw_zones(f, body, uid, form, z),
        },
        Mode::EditDaemon { form } => draw_form(f, body, " Daemon settings ", form),
        _ => draw_list(f, body, app),
    }

    let keys = match &app.mode {
        Mode::List => LIST_KEYS.to_string(),
        Mode::Confirm { .. } => "y confirm · n cancel".to_string(),
        Mode::EditDial { zones: Some(z), .. } => match &z.editing {
            Some(ed) => format!("{}\n{ZONE_FORM_KEYS}", ed.form.help()),
            None => format!("{ZONE_LIST_HELP}\n{ZONE_LIST_KEYS}"),
        },
        Mode::EditDial { form, .. } | Mode::EditDaemon { form } => {
            format!("{}\n{FORM_KEYS}", form.help())
        }
    };

    // Footer: source and colour lines, colour strip, then messages and help.
    let [top, strip_area, footer] = Layout::vertical([
        Constraint::Length(if editing_dial { 3 } else { 0 }),
        Constraint::Length(if strip { 2 } else { 0 }),
        Constraint::Min(1),
    ])
    .areas(footer);
    let mut top_lines: Vec<Line> = Vec::new();
    if let Some(p) = app.preview_line() {
        top_lines.push(Line::from(p).bold());
    }
    if let Some(c) = app.color_line() {
        top_lines.push(Line::from(c).bold());
    }
    if let Some(l) = app.field_line() {
        top_lines.push(Line::from(l).italic());
    }
    f.render_widget(Paragraph::new(top_lines), top);
    if strip && let Some(p) = app.color_preview() {
        f.render_widget(Paragraph::new(color_strip(&p, strip_area.width)), strip_area);
    }

    let mut lines: Vec<Line> = Vec::new();
    if let Some(p) = app.provision_line() {
        lines.push(Line::from(p).bold());
    }
    if !app.message.is_empty() {
        lines.push(Line::from(app.message.as_str()));
    }
    lines.extend(keys.lines().map(|l| Line::from(l.to_string()).dim()));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), footer);

    if let Mode::Confirm { prompt, .. } = &app.mode {
        let area = centered(f.area(), 60, 5);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(prompt.as_str())
                .wrap(Wrap { trim: true })
                .block(Block::bordered().title(" Confirm ")),
            area,
        );
    }
}

fn draw_list(f: &mut Frame, area: Rect, app: &App) {
    let rows: Vec<Row> = app
        .rows()
        .into_iter()
        .map(|r| {
            let error_style = if r.error.is_empty() { Style::default() } else { Style::default().red() };
            Row::new(vec![
                format!("{}{}", r.index.map_or("-".into(), |i| i.to_string()), if r.marked { " ⇄" } else { "" }).into(),
                r.uid.into(),
                r.name.into(),
                r.source.into(),
                r.percent.map_or("-".into(), |p| format!("{p:>3} %")).into(),
                r.value.into(),
                ratatui::text::Text::from(r.error).style(error_style),
            ])
        })
        .collect();
    let empty = rows.is_empty();
    let table = Table::new(
        rows,
        [
            Constraint::Length(5),
            Constraint::Length(25),
            Constraint::Length(14),
            Constraint::Length(24),
            Constraint::Length(6),
            Constraint::Length(12),
            Constraint::Min(10),
        ],
    )
    .header(Row::new(["Bus", "UID", "Name", "Source", "Needle", "Value", "Status"]).bold())
    .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED))
    .block(Block::bordered().title(" Dials "));
    let mut state = TableState::default().with_selected((!empty).then_some(app.selected));
    f.render_stateful_widget(table, area, &mut state);
}

fn draw_form(f: &mut Frame, area: Rect, title: &str, form: &Form) {
    let rows: Vec<Row> = form
        .visible()
        .into_iter()
        .map(|i| {
            let field = &form.fields[i];
            let mut value = field.value.clone();
            if i == form.cursor && field.free {
                value.push('▏');
            }
            if !field.options.is_empty() {
                value = format!("‹ {value} ›");
            }
            let row = Row::new(vec![field.label.to_string(), value]);
            if i == form.cursor { row.style(Style::default().add_modifier(Modifier::REVERSED)) } else { row }
        })
        .collect();
    let table = Table::new(rows, [Constraint::Length(16), Constraint::Min(10)]).block(Block::bordered().title(title));
    f.render_widget(table, area);
}

/// Colour sample for a zone row; empty without 24-bit colour, where an RGB
/// colour would be shown approximated or wrong.
fn swatch(c: vudial_core::config::Color, truecolor: bool) -> Span<'static> {
    if truecolor {
        Span::styled("  ", Style::default().bg(TuiColor::Rgb(c.r, c.g, c.b)))
    } else {
        Span::raw("")
    }
}

fn draw_zones(f: &mut Frame, area: Rect, uid: &str, form: &Form, z: &ZoneEdit) {
    let tc = truecolor();
    let rows: Vec<Row> = form
        .zones
        .iter()
        .enumerate()
        .map(|(i, zone)| {
            Row::new(vec![
                Line::from(format!("{}", i + 1)),
                Line::from(swatch(zone.color, tc)),
                Line::from(form::describe_zone(zone)),
            ])
        })
        .collect();
    let empty = rows.is_empty();
    let title = format!(" Dial {uid} · colour zones (top to bottom; lower wins) ");
    let table = Table::new(rows, [Constraint::Length(3), Constraint::Length(3), Constraint::Min(10)])
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .block(Block::bordered().title(title));
    if empty {
        let text = Paragraph::new("No zones: the base backlight is used for every value. Press a to add one.")
            .wrap(Wrap { trim: true })
            .block(Block::bordered().title(format!(" Dial {uid} · colour zones ")));
        f.render_widget(text, area);
        return;
    }
    let mut state = TableState::default().with_selected(Some(z.selected));
    f.render_stateful_widget(table, area, &mut state);
}

/// Two lines: the colour over the needle range, one cell per step, and
/// below it the range ends with a marker at the current value.
fn color_strip(p: &ColorPreview, width: u16) -> Vec<Line<'static>> {
    let w = width.max(1) as usize;
    let span = p.range.max - p.range.min;
    let at = |i: usize| p.range.min + (i as f64 + 0.5) / w as f64 * span;
    let bar: Vec<Span> = (0..w)
        .map(|i| {
            let c = color_at(p.base, &p.zones, at(i));
            Span::styled("█", Style::default().fg(TuiColor::Rgb(c.r, c.g, c.b)))
        })
        .collect();
    let mut marks: Vec<char> = vec![' '; w];
    let mut put = |pos: usize, s: &str| {
        for (k, ch) in s.chars().enumerate() {
            if let Some(slot) = marks.get_mut(pos + k) {
                *slot = ch;
            }
        }
    };
    let min = vudial_core::face::format_value(p.range.min);
    let max = vudial_core::face::format_value(p.range.max);
    put(0, &min);
    put(w.saturating_sub(max.chars().count()), &max);
    if let Some(v) = p.value {
        let pos = ((v - p.range.min) / span * w as f64).floor().clamp(0.0, (w - 1) as f64) as usize;
        put(pos, "▲");
    }
    vec![Line::from(bar), Line::from(marks.into_iter().collect::<String>())]
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vudial_core::config::{Color, Range, Zone};

    #[test]
    fn swatch_only_with_truecolor() {
        let c = Color { r: 255, g: 128, b: 0, w: 0 };
        assert_eq!(swatch(c, true).style.bg, Some(TuiColor::Rgb(255, 128, 0)));
        let plain = swatch(c, false);
        assert_eq!((plain.style.bg, plain.content.as_ref()), (None, ""));
    }

    #[test]
    fn strip_colours_cells_and_places_marker() {
        let red = Color { r: 255, g: 0, b: 0, w: 0 };
        let p = ColorPreview {
            base: Color::default(),
            zones: vec![Zone { above: Some(50.0), below: None, color: red, fade: 0.0 }],
            range: Range { min: 0.0, max: 100.0 },
            value: Some(25.0),
        };
        let lines = color_strip(&p, 10);
        let colours: Vec<_> = lines[0].spans.iter().map(|s| s.style.fg).collect();
        assert_eq!(colours[4], Some(TuiColor::Rgb(0, 0, 0)));
        assert_eq!(colours[5], Some(TuiColor::Rgb(255, 0, 0)));
        assert_eq!(lines[1].to_string(), "0 ▲    100");
    }
}
