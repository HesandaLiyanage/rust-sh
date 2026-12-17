use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, Padding, Paragraph, Wrap};

use super::form::{Form, Input};
use super::{App, Overlay, Page};

// termcn Aura: https://www.termcn.dev/r/ink%2Ftheme-aura.json
const BACKGROUND: Color = Color::Rgb(0x15, 0x14, 0x1b);
const FOREGROUND: Color = Color::Rgb(0xed, 0xec, 0xee);
const BORDER: Color = Color::Rgb(0x6d, 0x6a, 0x7e);
const MUTED: Color = Color::Rgb(0x24, 0x23, 0x29);
const SECONDARY: Color = Color::Rgb(0x2a, 0x28, 0x34);
const PRIMARY: Color = Color::Rgb(0xa2, 0x77, 0xff);
const INFO: Color = Color::Rgb(0x82, 0xe2, 0xff);
const SUCCESS: Color = Color::Rgb(0x61, 0xff, 0xca);
const ERROR: Color = Color::Rgb(0xff, 0x67, 0x67);
const WARNING: Color = Color::Rgb(0xff, 0xca, 0x85);

fn fg(color: Color) -> Style {
    Style::default().fg(color)
}

fn strong(color: Color) -> Style {
    fg(color).add_modifier(Modifier::BOLD)
}

fn panel(title: impl Into<Line<'static>>, border: Color, background: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(border))
        .style(fg(FOREGROUND).bg(background))
        .title(title)
        .padding(Padding::horizontal(1))
}

pub(super) fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Block::new().style(fg(FOREGROUND).bg(BACKGROUND)), area);
    if area.width < 48 || area.height < 21 {
        frame.render_widget(
            Paragraph::new("Resize to at least 48 × 21. Ctrl+C quits.").wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    let [header, search, main, status, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(2),
        Constraint::Min(0),
        Constraint::Length(2),
        Constraint::Length(1),
    ])
    .areas(area);
    let tab = |title, page| {
        Span::styled(
            title,
            if app.page == page {
                strong(BACKGROUND).bg(PRIMARY)
            } else {
                fg(FOREGROUND).bg(SECONDARY)
            },
        )
    };
    frame.render_widget(
        Line::from(vec![
            Span::styled("  rust-sh  ", strong(PRIMARY)),
            Span::raw("  "),
            tab(" Profiles ", Page::Profiles),
            Span::raw(" "),
            tab(" Keys ", Page::Keys),
        ]),
        header,
    );

    let is_searching = matches!(&app.overlay, Overlay::Search);
    if is_searching || !app.search.value().is_empty() {
        input(frame, search, " / ", &app.search, is_searching);
    } else {
        let prompt = match app.page {
            Page::Profiles => " Search names, hosts, and tags",
            Page::Keys => " Search key aliases",
        };
        frame.render_widget(
            Line::from(vec![
                Span::styled(" / ", strong(PRIMARY)),
                Span::raw(prompt),
            ]),
            search,
        );
    }
    workspace(frame, main, app);

    if let Some((message, is_error)) = &app.status {
        let color = if *is_error { ERROR } else { SUCCESS };
        frame.render_widget(
            Paragraph::new(message.as_str())
                .style(fg(color))
                .wrap(Wrap { trim: true }),
            status,
        );
    }

    let hints = match (&app.overlay, app.page) {
        (Overlay::Search, _) => " Enter done   Esc close   Ctrl+C quit",
        (_, Page::Profiles) if area.width >= 78 => {
            " ↑↓ select   Enter connect   n new   e edit   d remove   Tab keys   r reload   q quit"
        }
        (_, Page::Profiles) => " ↵ connect  n new  e edit  d remove  Tab keys  q",
        (_, Page::Keys) => " ↑↓ select   n import   d remove   Tab profiles   q quit",
    };
    frame.render_widget(
        Paragraph::new(hints).style(fg(FOREGROUND).bg(SECONDARY)),
        footer,
    );

    match &app.overlay {
        Overlay::Form(form) => draw_form(frame, area, form),
        Overlay::Confirm(name) => {
            let rect = centered(area, 60, 7);
            let title = match app.page {
                Page::Profiles => " Remove profile ",
                Page::Keys => " Remove private key ",
            };
            let popup = panel(title, WARNING, SECONDARY);
            let inner = popup.inner(rect);
            frame.render_widget(Clear, rect);
            frame.render_widget(popup, rect);
            frame.render_widget(
                Paragraph::new(vec![
                    Line::styled(name, strong(FOREGROUND)),
                    Line::from(match app.page {
                        Page::Profiles => "Delete this saved connection?",
                        Page::Keys => "Delete the managed copy of this key?",
                    }),
                    Line::default(),
                    Line::styled("y remove    n / Esc cancel", fg(WARNING)),
                ])
                .wrap(Wrap { trim: true }),
                inner,
            );
        }
        _ => {}
    }
}

fn workspace(frame: &mut Frame, area: Rect, app: &mut App) {
    let [navigation, details] =
        Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(area);
    let items = app.items();
    let total = if app.page == Page::Profiles {
        app.db.profiles.len()
    } else {
        app.keys.len()
    };
    let count = format!(" {} / {} ", items.len(), total);
    let title = if app.page == Page::Profiles {
        " Saved connections "
    } else {
        " Imported keys "
    };
    let list_panel = panel(title, PRIMARY, MUTED).title_bottom(Line::styled(count, fg(INFO)));
    let list_inner = list_panel.inner(navigation);
    frame.render_widget(list_panel, navigation);
    let selected = app.list.selected().and_then(|i| items.get(i)).copied();
    let detail_lines = details_for(app, selected);
    let detail_panel = panel(" Details ", BORDER, MUTED);
    let inner = detail_panel.inner(details);
    frame.render_widget(detail_panel, details);
    frame.render_widget(
        Paragraph::new(detail_lines).wrap(Wrap { trim: true }),
        inner,
    );
    if items.is_empty() {
        let message = if total == 0 {
            "Nothing saved yet"
        } else {
            "No matches"
        };
        frame.render_widget(Paragraph::new(message).style(fg(INFO)), list_inner);
    } else {
        let list = List::new(items.into_iter().map(|name| ListItem::new(name.to_owned())))
            .highlight_style(strong(BACKGROUND).bg(PRIMARY))
            .highlight_symbol("› ");
        frame.render_stateful_widget(list, list_inner, &mut app.list);
    }
}

fn details_for<'a>(app: &'a App, selected: Option<&'a str>) -> Vec<Line<'a>> {
    let Some(name) = selected else {
        let hint = if !app.search.value().is_empty() {
            "Press Esc to clear the search."
        } else if app.page == Page::Profiles {
            "Press n to add an SSH profile."
        } else {
            "Press n to import a private key."
        };
        return vec![Line::default(), Line::raw(hint)];
    };
    let mut lines = vec![
        Line::default(),
        Line::styled(name, strong(PRIMARY)),
        Line::default(),
    ];
    let field =
        |label, value: String| Line::from(vec![Span::styled(label, fg(INFO)), Span::raw(value)]);
    match app.page {
        Page::Profiles => {
            let profile = &app.db.profiles[name];
            lines.extend([
                field("Host    ", profile.host.clone()),
                field(
                    "User    ",
                    profile.user.clone().unwrap_or_else(|| "SSH default".into()),
                ),
                field(
                    "Port    ",
                    profile
                        .port
                        .map_or_else(|| "SSH default".into(), |port| port.to_string()),
                ),
                field(
                    "Key     ",
                    profile.key.clone().unwrap_or_else(|| "SSH default".into()),
                ),
                Line::default(),
            ]);
            if !profile.tags.is_empty() {
                lines.push(field(
                    "Tags    ",
                    profile.tags.iter().cloned().collect::<Vec<_>>().join(", "),
                ));
            }
        }
        Page::Keys => {
            let users: Vec<_> = app.db.key_users(name).collect();
            lines.push(field("Profiles   ", users.len().to_string()));
            lines.extend(users.into_iter().map(Line::raw));
        }
    }
    lines
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width - 4);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

fn draw_form(frame: &mut Frame, area: Rect, form: &Form) {
    let rect = centered(area, 64, form.fields.len() as u16 * 2 + 4);
    let popup = panel(format!(" {} ", form.title()), PRIMARY, SECONDARY);
    let body = popup.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(popup, rect);
    for (index, (label, field)) in form.fields.iter().enumerate() {
        let y = body.y + index as u16 * 2;
        let active = index == form.active;
        frame.render_widget(
            Line::styled(
                *label,
                if active {
                    strong(PRIMARY)
                } else {
                    fg(FOREGROUND)
                },
            ),
            Rect::new(body.x, y, body.width, 1),
        );
        input(
            frame,
            Rect::new(body.x, y + 1, body.width, 1),
            if active { "› " } else { "  " },
            field,
            active,
        );
    }
    frame.render_widget(
        Line::styled(form.hint(), fg(INFO)),
        Rect::new(body.x, body.bottom() - 2, body.width, 1),
    );
    frame.render_widget(
        Line::styled(
            "Tab next   Shift+Tab previous   Enter save   Esc cancel",
            fg(FOREGROUND),
        ),
        Rect::new(body.x, body.bottom() - 1, body.width, 1),
    );
}

fn input(frame: &mut Frame, rect: Rect, prefix: &'static str, input: &Input, active: bool) {
    let prefix_width = Line::raw(prefix).width() as u16;
    let width = rect.width.saturating_sub(prefix_width);
    let (value, cursor) = if active {
        input.visible(width)
    } else {
        (input.value(), 0)
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(prefix, strong(PRIMARY)),
            Span::raw(value),
        ]))
        .style(fg(FOREGROUND).bg(MUTED)),
        Rect::new(rect.x, rect.y, rect.width, 1),
    );
    if active {
        frame.set_cursor_position((rect.x + prefix_width + cursor, rect.y));
    }
}
