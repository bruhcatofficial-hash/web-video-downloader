use super::{App, ClickId, ClickTarget, Overlay, Screen, Step};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Gauge, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use web_video_downloader::ui::LogLevel;
use web_video_downloader::util::human_bytes;

// Warm dark + orange, in the spirit of Claude Code.
const BG: Color = Color::Rgb(20, 16, 15);
const PANEL: Color = Color::Rgb(30, 22, 19);
const BORDER: Color = Color::Rgb(96, 60, 46);
const MUTED: Color = Color::Rgb(165, 146, 136);
const DIM: Color = Color::Rgb(110, 92, 84);
const TEXT: Color = Color::Rgb(242, 232, 224);
const ORANGE: Color = Color::Rgb(217, 119, 87);
const ORANGE_BRIGHT: Color = Color::Rgb(248, 156, 112);
const ORANGE_DIM: Color = Color::Rgb(158, 86, 62);
const ORANGE_BG: Color = Color::Rgb(58, 34, 25);
const GREEN: Color = Color::Rgb(126, 231, 135);
const RED: Color = Color::Rgb(255, 108, 108);
const YELLOW: Color = Color::Rgb(232, 200, 120);

const SPINNER: [&str; 4] = ["✻", "✳", "✢", "✶"];
const LABEL_WIDTH: usize = 10;
const STEP_TITLES: [&str; 5] = ["URL", "Cookie", "Output", "Quality", "Format"];
const DOWNLOAD_TITLE: &str = "Download";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

struct ButtonDef {
    label: &'static str,
    id: ClickId,
    focused: bool,
    kind: ButtonKind,
}

fn button(label: &'static str, id: ClickId, focused: bool, kind: ButtonKind) -> ButtonDef {
    ButtonDef {
        label,
        id,
        focused,
        kind,
    }
}

fn fit_head(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if s.width() <= max_width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(1);
        if w + cw + 1 > max_width {
            break;
        }
        w += cw;
        out.push(ch);
    }
    out.push('…');
    out
}

fn fit_tail(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if s.width() <= max_width {
        return s.to_string();
    }
    let mut chars: Vec<char> = Vec::new();
    let mut w = 0usize;
    for ch in s.chars().rev() {
        let cw = ch.width().unwrap_or(1);
        if w + cw + 1 > max_width {
            break;
        }
        w += cw;
        chars.push(ch);
    }
    chars.reverse();
    format!("…{}", chars.into_iter().collect::<String>())
}

fn pad_label(label: &str, width: usize) -> String {
    let mut s = label.to_string();
    let w = s.width();
    if w < width {
        s.push_str(&" ".repeat(width - w));
    }
    s
}

fn add_click(clicks: &mut Vec<ClickTarget>, id: ClickId, rect: Rect) {
    if rect.width > 0 && rect.height > 0 {
        clicks.push(ClickTarget { id, rect });
    }
}

fn render_line(f: &mut Frame, area: Rect, row: u16, line: Line<'static>) {
    if row < area.height {
        f.render_widget(
            Paragraph::new(line),
            Rect {
                x: area.x,
                y: area.y + row,
                width: area.width,
                height: 1,
            },
        );
    }
}

fn render_text(f: &mut Frame, area: Rect, row: u16, text: String, style: Style) {
    if row < area.height {
        f.render_widget(
            Paragraph::new(Span::styled(fit_head(&text, area.width as usize), style)),
            Rect {
                x: area.x,
                y: area.y + row,
                width: area.width,
                height: 1,
            },
        );
    }
}

fn gutter(focused: bool, spans: &mut Vec<Span<'static>>) {
    if focused {
        spans.push(Span::styled(
            "❯ ",
            Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::raw("  "));
    }
}

fn field_line(
    label: &str,
    value: &str,
    focused: bool,
    masked: bool,
    width: usize,
    placeholder: &str,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    gutter(focused, &mut spans);
    spans.push(Span::styled(
        pad_label(label, LABEL_WIDTH),
        if focused {
            Style::default().fg(ORANGE).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(MUTED)
        },
    ));
    spans.push(Span::raw(" "));
    let shown = if masked && !value.is_empty() {
        "●".repeat(value.chars().count().min(width.max(1)))
    } else {
        value.to_string()
    };
    if shown.is_empty() {
        spans.push(Span::styled(
            fit_head(placeholder, width.saturating_sub(1)),
            Style::default().fg(DIM),
        ));
    } else {
        let style = if focused {
            Style::default().fg(TEXT).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(TEXT)
        };
        spans.push(Span::styled(
            fit_tail(&shown, width.saturating_sub(1)),
            style,
        ));
    }
    if focused {
        spans.push(Span::styled("▏", Style::default().fg(ORANGE)));
    }
    Line::from(spans)
}

fn selector_line(label: &str, value: &str, focused: bool, hint: &str) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    gutter(focused, &mut spans);
    spans.push(Span::styled(
        pad_label(label, LABEL_WIDTH),
        if focused {
            Style::default().fg(ORANGE).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(MUTED)
        },
    ));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        value.to_string(),
        if focused {
            Style::default().fg(TEXT).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(TEXT)
        },
    ));
    spans.push(Span::raw("  "));
    spans.push(Span::styled(hint.to_string(), Style::default().fg(DIM)));
    Line::from(spans)
}

fn draw_buttons(
    f: &mut Frame,
    area: Rect,
    y: u16,
    buttons: &[ButtonDef],
    clicks: &mut Vec<ClickTarget>,
) {
    let mut spans: Vec<Span<'static>> = vec![Span::raw("  ")];
    let mut x = area.x + 2;
    for b in buttons {
        let text = format!(" ▸ {} ", b.label);
        let w = text.width() as u16;
        let style = if b.focused {
            match b.kind {
                ButtonKind::Danger => Style::default()
                    .fg(BG)
                    .bg(RED)
                    .add_modifier(Modifier::BOLD),
                _ => Style::default()
                    .fg(BG)
                    .bg(ORANGE)
                    .add_modifier(Modifier::BOLD),
            }
        } else {
            match b.kind {
                ButtonKind::Primary => Style::default().fg(ORANGE),
                ButtonKind::Secondary => Style::default().fg(MUTED),
                ButtonKind::Danger => Style::default().fg(RED),
            }
        };
        spans.push(Span::styled(text, style));
        spans.push(Span::raw("  "));
        add_click(
            clicks,
            b.id,
            Rect {
                x,
                y,
                width: w,
                height: 1,
            },
        );
        x = x.saturating_add(w).saturating_add(2);
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        },
    );
}

fn dialog_block(title: &'static str, color: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title(Line::from(vec![
            Span::styled(" ✻ ", Style::default().fg(ORANGE)),
            Span::styled(
                title,
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ]))
        .style(Style::default().bg(PANEL))
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let w = ((r.width as u32 * percent_x as u32) / 100) as u16;
    let h = ((r.height as u32 * percent_y as u32) / 100) as u16;
    let w = w.max(48).min(r.width);
    let h = h.max(8).min(r.height);
    Rect {
        x: r.x + r.width.saturating_sub(w) / 2,
        y: r.y + r.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    }
}

fn current_step_index(app: &App) -> Option<usize> {
    match &app.screen {
        Screen::Home => None,
        Screen::Form => Some(app.step.index()),
        Screen::Running | Screen::Done(_) => Some(5),
    }
}

fn header_steps(app: &App) -> Line<'static> {
    let Some(current) = current_step_index(app) else {
        return Line::from(vec![
            Span::styled(
                "Home",
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ·  HLS · AES-128 · MP4", Style::default().fg(DIM)),
        ]);
    };
    let done = matches!(app.screen, Screen::Done(_));
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, title) in STEP_TITLES.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ›  ", Style::default().fg(DIM)));
        }
        let style = if i < current {
            Style::default().fg(GREEN)
        } else if i == current {
            Style::default().fg(ORANGE_BRIGHT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(DIM)
        };
        spans.push(Span::styled(format!("{} {}", i + 1, title), style));
    }
    spans.push(Span::styled("  ›  ", Style::default().fg(DIM)));
    let style = if done {
        Style::default().fg(GREEN)
    } else if current == 5 {
        Style::default().fg(ORANGE_BRIGHT).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(DIM)
    };
    spans.push(Span::styled(format!("6 {}", DOWNLOAD_TITLE), style));
    Line::from(spans)
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    if area.height >= 2 {
        let title = Line::from(vec![
            Span::styled(
                "✻ ",
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Web Video Downloader",
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  v{}", env!("CARGO_PKG_VERSION")),
                Style::default().fg(MUTED),
            ),
        ]);
        f.render_widget(
            Paragraph::new(title),
            Rect {
                x: area.x,
                y: area.y + 1,
                width: area.width,
                height: 1,
            },
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "local only",
                Style::default().fg(DIM),
            )))
            .alignment(Alignment::Right),
            Rect {
                x: area.x,
                y: area.y + 1,
                width: area.width,
                height: 1,
            },
        );
    }
    if area.height >= 3 {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "─".repeat(area.width as usize),
                Style::default().fg(BORDER),
            ))),
            Rect {
                x: area.x,
                y: area.y + 2,
                width: area.width,
                height: 1,
            },
        );
    }
    if area.height >= 4 {
        f.render_widget(
            Paragraph::new(header_steps(app)),
            Rect {
                x: area.x,
                y: area.y + 3,
                width: area.width,
                height: 1,
            },
        );
    }
}

fn draw_home(f: &mut Frame, app: &App, area: Rect, clicks: &mut Vec<ClickTarget>) {
    if area.height == 0 {
        return;
    }
    render_text(
        f,
        area,
        1,
        "What would you like to do?".to_string(),
        Style::default().fg(MUTED),
    );
    let items: Vec<String> = vec![
        "New download".to_string(),
        if app.profiles.profiles.is_empty() {
            "Saved logins".to_string()
        } else {
            format!("Saved logins ({})", app.profiles.profiles.len())
        },
        "Quit".to_string(),
    ];
    for (i, label) in items.iter().enumerate() {
        let row = 3 + i as u16;
        if row >= area.height {
            break;
        }
        let selected = app.home_selected == i;
        let line = Line::from(vec![
            Span::styled(
                if selected { "❯ " } else { "  " },
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                label.clone(),
                if selected {
                    Style::default()
                        .fg(ORANGE_BRIGHT)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TEXT)
                },
            ),
        ]);
        let style = if selected {
            Style::default().bg(ORANGE_BG)
        } else {
            Style::default().bg(BG)
        };
        f.render_widget(
            Paragraph::new(line).style(style),
            Rect {
                x: area.x,
                y: area.y + row,
                width: area.width,
                height: 1,
            },
        );
        add_click(
            clicks,
            ClickId::HomeItem(i),
            Rect {
                x: area.x,
                y: area.y + row,
                width: area.width,
                height: 1,
            },
        );
    }
    let profile_row = 7u16;
    if profile_row < area.height {
        render_text(
            f,
            area,
            profile_row,
            format!("Active profile: {}", app.selected_profile_name()),
            Style::default().fg(DIM),
        );
    }
    if let Some((level, msg)) = app.logs.back() {
        if matches!(level, LogLevel::Warn | LogLevel::Error) && profile_row + 1 < area.height {
            let color = if matches!(level, LogLevel::Error) {
                RED
            } else {
                YELLOW
            };
            render_text(f, area, profile_row + 1, msg.clone(), Style::default().fg(color));
        }
    }
}

fn step_hint(step: Step) -> &'static str {
    match step {
        Step::Url => {
            "Paste a replay page URL or a direct .m3u8 / .mp4 link. Separate multiple URLs with spaces."
        }
        Step::Cookie => "Optional for public replays. F2 reveals the value.",
        Step::Output => "A folder, or a full filename when downloading a single video.",
        Step::Quality => "best / worst / 720 / 1080p",
        Step::Format => "Choose the output container. Audio-only formats download music.",
    }
}

fn step_placeholder(step: Step) -> &'static str {
    match step {
        Step::Url => "https://...",
        Step::Cookie => "ko_token=... (optional)",
        Step::Output => "downloads",
        Step::Quality => "best",
        Step::Format => "",
    }
}

fn step_label(step: Step) -> &'static str {
    match step {
        Step::Url => "URL",
        Step::Cookie => "Cookie",
        Step::Output => "Output",
        Step::Quality => "Quality",
        Step::Format => "Format",
    }
}

fn draw_step_page(f: &mut Frame, app: &App, area: Rect, clicks: &mut Vec<ClickTarget>) {
    if area.height == 0 {
        return;
    }
    let step = app.step;
    let focus = app.focus;
    render_text(
        f,
        area,
        0,
        format!("Step {} of 5  ·  {}", step.index() + 1, step.title()),
        Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
    );
    render_text(
        f,
        area,
        1,
        step_hint(step).to_string(),
        Style::default().fg(MUTED),
    );
    if step == Step::Format {
        draw_format_list(f, app, area, clicks);
        return;
    }
    let value_width = (area.width as usize).saturating_sub(2 + LABEL_WIDTH + 4);
    let (value, masked) = match step {
        Step::Url => (app.urls.as_str(), false),
        Step::Cookie => (app.cookie.as_str(), !app.show_cookie),
        Step::Output => (app.out_dir.as_str(), false),
        Step::Quality => (app.quality.as_str(), false),
        Step::Format => ("", false),
    };
    let line = field_line(
        step_label(step),
        value,
        focus == 0,
        masked,
        value_width,
        step_placeholder(step),
    );
    render_line(f, area, 2, line);
    add_click(
        clicks,
        ClickId::Field(0),
        Rect {
            x: area.x,
            y: area.y + 2,
            width: area.width,
            height: 1,
        },
    );
    if step == Step::Cookie && area.height > 3 {
        let line = selector_line(
            "Profile",
            &app.selected_profile_name(),
            focus == 3,
            "Enter choose · s save",
        );
        render_line(f, area, 3, line);
        add_click(
            clicks,
            ClickId::OpenProfile,
            Rect {
                x: area.x,
                y: area.y + 3,
                width: area.width,
                height: 1,
            },
        );
    }
    if area.height <= 4 {
        return;
    }
    let buttons = match step {
        Step::Url => vec![
            button("Next", ClickId::Next, focus == 1, ButtonKind::Primary),
            button("Quit", ClickId::Quit, focus == 2, ButtonKind::Secondary),
        ],
        Step::Cookie => vec![
            button("Next", ClickId::Next, focus == 1, ButtonKind::Primary),
            button("Back", ClickId::Back, focus == 2, ButtonKind::Secondary),
        ],
        Step::Output => vec![
            button("Next", ClickId::Next, focus == 1, ButtonKind::Primary),
            button("Back", ClickId::Back, focus == 2, ButtonKind::Secondary),
        ],
        Step::Quality => vec![
            button("Next", ClickId::Next, focus == 1, ButtonKind::Primary),
            button("Back", ClickId::Back, focus == 2, ButtonKind::Secondary),
        ],
        Step::Format => Vec::new(),
    };
    draw_buttons(f, area, area.y + 4, &buttons, clicks);
}

fn draw_format_list(f: &mut Frame, app: &App, area: Rect, clicks: &mut Vec<ClickTarget>) {
    let options = web_video_downloader::format::tui_formats();
    let selected = app.format_idx % options.len();
    let start_row = 2u16;
    for (i, fmt) in options.iter().enumerate() {
        let row = start_row + i as u16;
        if row >= area.height {
            break;
        }
        let is_sel = i == selected;
        let label = web_video_downloader::format::tui_label(*fmt);
        let line = Line::from(vec![
            Span::styled(
                if is_sel { "❯ " } else { "  " },
                Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("◉ {}  ", if is_sel { "selected" } else { "         " }),
                Style::default().fg(if is_sel { ORANGE_BRIGHT } else { DIM }),
            ),
            Span::styled(
                label.to_string(),
                if is_sel {
                    Style::default().fg(ORANGE_BRIGHT).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TEXT)
                },
            ),
        ]);
        f.render_widget(
            Paragraph::new(line).style(if is_sel {
                Style::default().bg(ORANGE_BG)
            } else {
                Style::default().bg(BG)
            }),
            Rect {
                x: area.x,
                y: area.y + row,
                width: area.width,
                height: 1,
            },
        );
        add_click(
            clicks,
            ClickId::FormatOption(i),
            Rect {
                x: area.x,
                y: area.y + row,
                width: area.width,
                height: 1,
            },
        );
    }
    let buttons_y = area.y + 2 + options.len() as u16 + 1;
    if buttons_y < area.y + area.height {
        let buttons = vec![
            button("Start download", ClickId::Start, app.focus == 1, ButtonKind::Primary),
            button("Back", ClickId::Back, app.focus == 2, ButtonKind::Secondary),
        ];
        draw_buttons(
            f,
            Rect {
                x: area.x,
                y: buttons_y,
                width: area.width,
                height: 1,
            },
            buttons_y,
            &buttons,
            clicks,
        );
    }
}

fn draw_progress(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let spin = SPINNER[(app.tick as usize) % SPINNER.len()];
    let (rest, ratio) = if let Some(p) = &app.progress {
        let (pos_text, len_text) = if p.len > 10_000 {
            (human_bytes(p.pos), human_bytes(p.len))
        } else {
            (p.pos.to_string(), p.len.to_string())
        };
        let pct = if p.len > 0 {
            format!(
                "{:>3}%",
                ((p.pos as f64 / p.len as f64) * 100.0).clamp(0.0, 100.0) as u32
            )
        } else {
            String::new()
        };
        let mut line = format!("{}  {}/{}", p.label, pos_text, len_text);
        if !p.msg.is_empty() {
            line.push_str(&format!("  {}", p.msg));
        }
        if !pct.is_empty() {
            line.push_str(&format!("  {}", pct));
        }
        (
            line,
            if p.len > 0 {
                Some((p.pos as f64 / p.len as f64).clamp(0.0, 1.0))
            } else {
                None
            },
        )
    } else {
        (
            if app.stage.is_empty() {
                "Working…".to_string()
            } else {
                app.stage.clone()
            },
            None,
        )
    };
    let head = Line::from(vec![
        Span::styled(
            format!("{spin} "),
            Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            fit_head(&rest, area.width.saturating_sub(2) as usize),
            Style::default().fg(TEXT),
        ),
    ]);
    render_line(f, area, 0, head);
    if area.height >= 2 {
        if let Some(r) = ratio {
            let gauge = Gauge::default()
                .ratio(r)
                .style(Style::default().bg(Color::Rgb(46, 32, 27)))
                .gauge_style(
                    Style::default()
                        .fg(ORANGE)
                        .bg(Color::Rgb(46, 32, 27)),
                )
                .label("");
            f.render_widget(
                gauge,
                Rect {
                    x: area.x,
                    y: area.y + 1,
                    width: area.width,
                    height: 1,
                },
            );
        }
    }
}

fn draw_activity(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let take = area.height as usize;
    let start = app.logs.len().saturating_sub(take);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (level, msg) in app.logs.iter().skip(start) {
        let (glyph, color) = match level {
            LogLevel::Info => ("⏺", ORANGE),
            LogLevel::Ok => ("✔", GREEN),
            LogLevel::Warn => ("▲", YELLOW),
            LogLevel::Error => ("✖", RED),
        };
        let text = format!("{glyph} {msg}");
        lines.push(Line::from(Span::styled(
            fit_head(&text, area.width as usize),
            Style::default().fg(color),
        )));
    }
    if !lines.is_empty() {
        f.render_widget(Paragraph::new(lines), area);
    }
}

fn draw_cancel_bar(f: &mut Frame, app: &App, area: Rect, clicks: &mut Vec<ClickTarget>) {
    let buttons = vec![button(
        "Cancel download",
        ClickId::CancelDownload,
        false,
        ButtonKind::Danger,
    )];
    let label = if app.stage.is_empty() {
        "Working…".to_string()
    } else {
        app.stage.clone()
    };
    render_text(f, area, 0, label, Style::default().fg(MUTED));
    if area.height >= 2 {
        draw_buttons(f, area, area.y + 1, &buttons, clicks);
    }
}

fn draw_done(f: &mut Frame, app: &App, area: Rect, clicks: &mut Vec<ClickTarget>) {
    if area.height == 0 {
        return;
    }
    let failed = app.last_error.is_some();
    let (glyph, color, title) = if failed {
        ("✖", RED, "Run failed")
    } else {
        ("✻", GREEN, "All done!")
    };
    let head = Line::from(vec![
        Span::styled(
            format!("{glyph} "),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            title,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ]);
    render_line(f, area, 0, head);
    if let Some(err) = &app.last_error {
        let first = err.lines().next().unwrap_or("").to_string();
        render_text(f, area, 1, first, Style::default().fg(TEXT));
    }
    if area.height >= 3 {
        let buttons = vec![
            button("Home", ClickId::NewDownload, false, ButtonKind::Primary),
            button("Quit", ClickId::QuitApp, false, ButtonKind::Secondary),
        ];
        draw_buttons(f, area, area.y + 2, &buttons, clicks);
    }
}

fn footer_text(app: &App) -> String {
    let (status, hint) = match &app.overlay {
        Overlay::ProfilePicker { .. } => (
            "Profiles",
            "click or ↑↓ choose · Enter apply · d delete · Esc close",
        ),
        Overlay::SaveProfile { .. } => ("Save profile", "Type a name · Enter save · Esc cancel"),
        Overlay::ConfirmDelete { .. } => ("Delete profile", "y / Enter delete · n / Esc cancel"),
        Overlay::None => match &app.screen {
            Screen::Home => ("Home", "↑↓ select · Enter open · mouse click · Esc quit"),
            Screen::Form => match app.step {
                Step::Url => ("Ready", "Tab/↑↓ move · Enter next · Esc home"),
                Step::Cookie => (
                    "Ready",
                    "Tab/↑↓ move · Enter next · s save · F2 reveal · Esc back",
                ),
                Step::Output => ("Ready", "Tab/↑↓ move · Enter next · Esc back"),
                Step::Quality => ("Ready", "Tab/↑↓ move · Enter next · Esc back"),
                Step::Format => ("Ready", "↑↓ or click choose · Enter start · Esc back"),
            },
            Screen::Running => ("Working…", "Esc cancel · click Cancel download"),
            Screen::Done(_) => ("Done", "Enter home · Esc quit"),
        },
    };
    format!("{status}  ·  {hint}")
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let line = Line::from(vec![
        Span::styled(
            "✻ ",
            Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            fit_head(&footer_text(app), area.width.saturating_sub(2) as usize),
            Style::default().fg(MUTED),
        ),
    ]);
    render_line(f, area, 0, line);
}

fn draw_profile_picker(f: &mut Frame, app: &App, area: Rect, selected: usize, clicks: &mut Vec<ClickTarget>) {
    let popup = centered_rect(76, 68, area);
    f.render_widget(Clear, popup);
    let block = dialog_block("Login profiles", ORANGE_DIM);
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    if inner.height < 2 {
        return;
    }
    let items_height = inner.height - 1;
    let item_count = app.profiles.profiles.len() + 1;
    let visible = items_height as usize;
    let offset = if selected >= visible {
        selected + 1 - visible
    } else {
        0
    };
    let mut rows: Vec<(usize, Line<'static>)> = Vec::new();
    for slot in 0..visible {
        let idx = offset + slot;
        if idx >= item_count {
            break;
        }
        if idx == 0 {
            let is_sel = selected == 0;
            rows.push((
                0,
                Line::from(vec![
                    Span::styled(
                        if is_sel { "❯ " } else { "  " },
                        Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "No profile (enter the cookie manually)",
                        if is_sel {
                            Style::default().fg(ORANGE_BRIGHT).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(TEXT)
                        },
                    ),
                ]),
            ));
            continue;
        }
        let p = &app.profiles.profiles[idx - 1];
        let is_sel = selected == idx;
        let text = format!("{}  ·  {}", p.name, p.subtitle());
        rows.push((
            idx,
            Line::from(vec![
                Span::styled(
                    if is_sel { "❯ " } else { "  " },
                    Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    fit_head(&text, inner.width.saturating_sub(2) as usize),
                    if is_sel {
                        Style::default().fg(ORANGE_BRIGHT).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(TEXT)
                    },
                ),
            ]),
        ));
    }
    for (row, (idx, line)) in rows.into_iter().enumerate() {
        let y = inner.y + row as u16;
        let is_sel = idx == selected;
        f.render_widget(
            Paragraph::new(line).style(if is_sel {
                Style::default().bg(ORANGE_BG)
            } else {
                Style::default().bg(PANEL)
            }),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
        add_click(
            clicks,
            ClickId::PickerItem(idx),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
    }
    if app.profiles.profiles.is_empty() && inner.height > 2 {
        f.render_widget(
            Paragraph::new(Span::styled(
                "No saved profiles yet.",
                Style::default().fg(MUTED),
            )),
            Rect {
                x: inner.x,
                y: inner.y + 1,
                width: inner.width,
                height: 1,
            },
        );
    }
    let mut buttons = Vec::new();
    if !app.cookie.trim().is_empty() || !app.cookie_file.trim().is_empty() {
        buttons.push(button("Save current", ClickId::PickerSave, false, ButtonKind::Secondary));
    }
    if selected > 0 {
        buttons.push(button("Delete", ClickId::PickerDelete, false, ButtonKind::Danger));
    }
    buttons.push(button("Close", ClickId::PickerClose, false, ButtonKind::Secondary));
    let button_y = inner.y + inner.height - 1;
    draw_buttons(
        f,
        Rect {
            x: inner.x,
            y: button_y,
            width: inner.width,
            height: 1,
        },
        button_y,
        &buttons,
        clicks,
    );
}

fn draw_save_profile(f: &mut Frame, app: &App, name: &str, area: Rect, clicks: &mut Vec<ClickTarget>) {
    let popup = centered_rect(64, 34, area);
    f.render_widget(Clear, popup);
    let block = dialog_block("Save login profile", ORANGE_DIM);
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    if inner.height < 2 {
        return;
    }
    render_text(
        f,
        inner,
        0,
        "Name".to_string(),
        Style::default().fg(MUTED),
    );
    let input = Line::from(vec![
        Span::styled(
            "❯ ",
            Style::default().fg(ORANGE).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            fit_tail(name, inner.width.saturating_sub(4) as usize),
            Style::default().fg(TEXT).add_modifier(Modifier::UNDERLINED),
        ),
        Span::styled("▏", Style::default().fg(ORANGE)),
    ]);
    render_line(f, inner, 1, input);
    if inner.height > 2 {
        let cookie_state = if app.cookie.trim().is_empty() { "empty" } else { "filled" };
        let file_state = if app.cookie_file.trim().is_empty() { "empty" } else { "filled" };
        render_text(
            f,
            inner,
            2,
            format!("Cookie: {cookie_state}    Cookie file: {file_state}"),
            Style::default().fg(MUTED),
        );
    }
    let buttons = vec![
        button("Save", ClickId::SaveConfirm, false, ButtonKind::Primary),
        button("Cancel", ClickId::SaveCancel, false, ButtonKind::Secondary),
    ];
    let button_y = inner.y + inner.height - 1;
    draw_buttons(
        f,
        Rect {
            x: inner.x,
            y: button_y,
            width: inner.width,
            height: 1,
        },
        button_y,
        &buttons,
        clicks,
    );
}

fn draw_confirm_delete(f: &mut Frame, app: &App, index: usize, area: Rect, clicks: &mut Vec<ClickTarget>) {
    let popup = centered_rect(58, 30, area);
    f.render_widget(Clear, popup);
    let block = dialog_block("Delete profile", RED);
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    if inner.height < 2 {
        return;
    }
    let name = app
        .profiles
        .profiles
        .get(index)
        .map(|p| p.name.clone())
        .unwrap_or_default();
    render_text(
        f,
        inner,
        0,
        format!("Delete profile \"{name}\"?"),
        Style::default().fg(TEXT),
    );
    let buttons = vec![
        button("Delete", ClickId::DeleteYes, false, ButtonKind::Danger),
        button("Cancel", ClickId::DeleteNo, false, ButtonKind::Secondary),
    ];
    let button_y = inner.y + inner.height - 1;
    draw_buttons(
        f,
        Rect {
            x: inner.x,
            y: button_y,
            width: inner.width,
            height: 1,
        },
        button_y,
        &buttons,
        clicks,
    );
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(BG)), area);
    if area.height < 12 || area.width < 44 {
        f.render_widget(
            Paragraph::new("Terminal too small. Resize to at least 44x12.")
                .style(Style::default().fg(RED).bg(BG)),
            area,
        );
        return;
    }

    let mut clicks: Vec<ClickTarget> = Vec::new();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Min(1)])
        .split(area);
    draw_header(f, app, chunks[0]);
    let body = chunks[1];

    match &app.screen {
        Screen::Home => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(8), Constraint::Length(1)])
                .split(body);
            draw_home(f, app, parts[0], &mut clicks);
            draw_footer(f, app, parts[1]);
        }
        Screen::Form => {
            let top_height = if matches!(app.step, Step::Format) {
                11
            } else {
                5
            };
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(top_height),
                    Constraint::Min(2),
                    Constraint::Length(1),
                ])
                .split(body);
            draw_step_page(f, app, parts[0], &mut clicks);
            draw_activity(f, app, parts[1]);
            draw_footer(f, app, parts[2]);
        }
        Screen::Running => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Length(2),
                    Constraint::Min(2),
                    Constraint::Length(1),
                ])
                .split(body);
            draw_progress(f, app, parts[0]);
            draw_cancel_bar(f, app, parts[1], &mut clicks);
            draw_activity(f, app, parts[2]);
            draw_footer(f, app, parts[3]);
        }
        Screen::Done(_) => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(2),
                    Constraint::Length(1),
                ])
                .split(body);
            draw_done(f, app, parts[0], &mut clicks);
            draw_activity(f, app, parts[1]);
            draw_footer(f, app, parts[2]);
        }
    }

    match &app.overlay {
        Overlay::None => {}
        Overlay::ProfilePicker { selected } => {
            draw_profile_picker(f, app, area, *selected, &mut clicks);
        }
        Overlay::SaveProfile { name } => {
            draw_save_profile(f, app, name, area, &mut clicks);
        }
        Overlay::ConfirmDelete { index } => {
            draw_confirm_delete(f, app, *index, area, &mut clicks);
        }
    }

    app.clicks = clicks;
}
