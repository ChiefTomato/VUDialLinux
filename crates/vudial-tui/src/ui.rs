//! Drawing.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Row, Table, TableState, Wrap};

use crate::app::{App, Mode};
use crate::form::Form;

const LIST_KEYS: &str = "↑/↓ select · Enter edit · x remove config · s daemon settings · p provision · r reload config · q quit";
const FORM_KEYS: &str = "↑/↓ field · ←/→ choose · type to edit · Ctrl-U clear · Enter save · Esc cancel";

pub fn draw(f: &mut Frame, app: &App) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(5),
    ])
    .areas(f.area());

    f.render_widget(Line::from(vec!["vudial ".bold(), Span::raw(app.hub_line())]), header);

    match &app.mode {
        Mode::EditDial { uid, form } => draw_form(f, body, &format!(" Dial {uid} "), form),
        Mode::EditDaemon { form } => draw_form(f, body, " Daemon settings ", form),
        _ => draw_list(f, body, app),
    }

    let keys = match &app.mode {
        Mode::List => LIST_KEYS.to_string(),
        Mode::Confirm { .. } => "y confirm · n cancel".to_string(),
        Mode::EditDial { form, .. } | Mode::EditDaemon { form } => {
            format!("{}\n{FORM_KEYS}", form.current().help)
        }
    };
    let mut lines: Vec<Line> = Vec::new();
    if let Some(p) = app.preview_line() {
        lines.push(Line::from(p).bold());
    }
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
                r.index.map_or("-".into(), |i| i.to_string()).into(),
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
            Constraint::Length(3),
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

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}
