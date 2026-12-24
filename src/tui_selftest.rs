use super::*;
use anyhow::{bail, Result};
use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn compact_buffer(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let content: String = buf
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect::<Vec<_>>()
        .join("");
    content.chars().filter(|c| !c.is_whitespace()).collect()
}

fn click(app: &mut App, id: ClickId, tx: &UnboundedSender<UiEvent>) -> Result<()> {
    let target = app
        .clicks
        .iter()
        .rev()
        .find(|c| c.id == id)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("TUI selftest: click target {id:?} not found"))?;
    let event = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: target.rect.x + target.rect.width / 2,
        row: target.rect.y,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_event(event, tx);
    Ok(())
}

fn draw_ok(terminal: &mut Terminal<TestBackend>, app: &mut App) -> Result<String> {
    terminal.draw(|f| draw(f, app))?;
    Ok(compact_buffer(terminal))
}

pub fn run_selftest() -> Result<()> {
    let tmp_dir = std::env::temp_dir().join(format!(
        "web-video-downloader-tui-selftest-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&tmp_dir)?;
    let path = tmp_dir.join("profiles.json");
    let store = ProfileStore::load_from(path.clone());
    let mut app = App::new(store);
    let backend = TestBackend::new(110, 34);
    let mut terminal = Terminal::new(backend)?;
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

    // Home screen is the starting page.
    let screen = draw_ok(&mut terminal, &mut app)?;
    if app.screen != Screen::Home {
        bail!("TUI selftest: did not start on Home");
    }
    if !screen.contains("WebVideoDownloader") {
        bail!("TUI selftest: title not found");
    }
    if !screen.contains("Newdownload") {
        bail!("TUI selftest: home menu not found");
    }

    // Click "New download".
    click(&mut app, ClickId::HomeItem(0), &tx)?;
    if app.screen != Screen::Form || app.step != Step::Url {
        bail!("TUI selftest: New download did not open the URL step");
    }

    // Empty URL must not advance.
    let _ = draw_ok(&mut terminal, &mut app)?;
    click(&mut app, ClickId::Next, &tx)?;
    if app.step != Step::Url {
        bail!("TUI selftest: empty URL advanced");
    }
    app.urls = "https://example.com/replay".to_string();
    let _ = draw_ok(&mut terminal, &mut app)?;
    click(&mut app, ClickId::Next, &tx)?;
    if app.step != Step::Cookie {
        bail!("TUI selftest: URL step did not advance to Cookie");
    }

    // Fill the cookie, move through Output to Quality, then back.
    app.cookie = "ko_token=selftest-secret".to_string();
    let _ = draw_ok(&mut terminal, &mut app)?;
    click(&mut app, ClickId::Next, &tx)?;
    if app.step != Step::Output {
        bail!("TUI selftest: Cookie step did not advance to Output");
    }
    let _ = draw_ok(&mut terminal, &mut app)?;
    click(&mut app, ClickId::Next, &tx)?;
    if app.step != Step::Quality {
        bail!("TUI selftest: Output step did not advance to Quality");
    }
    let quality_screen = draw_ok(&mut terminal, &mut app)?;
    if !quality_screen.contains("Next") {
        bail!("TUI selftest: quality Next button not found");
    }
    click(&mut app, ClickId::Next, &tx)?;
    if app.step != Step::Format {
        bail!("TUI selftest: Quality did not advance to Format");
    }
    let format_screen = draw_ok(&mut terminal, &mut app)?;
    if !format_screen.contains("M4A(audioonly)") {
        bail!("TUI selftest: audio-only format option not shown");
    }
    click(&mut app, ClickId::FormatOption(4), &tx)?;
    if app.selected_format().token() != "m4a" {
        bail!("TUI selftest: clicking a format option did not select it");
    }
    click(&mut app, ClickId::Back, &tx)?;
    if app.step != Step::Quality {
        bail!("TUI selftest: Back did not return to Quality");
    }
    app.step = Step::Cookie;
    app.focus = 0;

    // Login profile: save, reload through DPAPI, and apply by mouse click.
    app.save_current_profile("selftest")?;
    if app.profiles.profiles.len() != 1 {
        bail!("TUI selftest: profile was not saved");
    }
    let loaded = ProfileStore::load_from(path.clone());
    if loaded.profiles.len() != 1
        || loaded.profiles[0].cookie.as_deref() != Some("ko_token=selftest-secret")
    {
        bail!("TUI selftest: DPAPI profile roundtrip failed");
    }
    app.selected_profile = None;
    app.cookie.clear();
    app.overlay = Overlay::ProfilePicker { selected: 0 };
    let _ = draw_ok(&mut terminal, &mut app)?;
    click(&mut app, ClickId::PickerItem(1), &tx)?;
    if app.cookie != "ko_token=selftest-secret" || !matches!(app.overlay, Overlay::None) {
        bail!("TUI selftest: clicking a profile did not apply it");
    }

    // Overlays render.
    app.overlay = Overlay::ProfilePicker { selected: 1 };
    let _ = draw_ok(&mut terminal, &mut app)?;
    app.overlay = Overlay::SaveProfile {
        name: "Test profile".to_string(),
    };
    let _ = draw_ok(&mut terminal, &mut app)?;
    app.overlay = Overlay::ConfirmDelete { index: 0 };
    let _ = draw_ok(&mut terminal, &mut app)?;
    app.overlay = Overlay::None;

    // Home -> Saved logins opens the picker.
    app.screen = Screen::Home;
    app.home_selected = 0;
    let _ = draw_ok(&mut terminal, &mut app)?;
    click(&mut app, ClickId::HomeItem(1), &tx)?;
    if !matches!(app.overlay, Overlay::ProfilePicker { .. }) {
        bail!("TUI selftest: Saved logins did not open the picker");
    }
    app.overlay = Overlay::None;

    // Running screen and Cancel button.
    app.screen = Screen::Running;
    app.stage = "Downloading segments".to_string();
    app.progress = Some(ProgressState {
        label: "Downloading segments".to_string(),
        pos: 2,
        len: 10,
        msg: "1.0 MB downloaded".to_string(),
    });
    let running_screen = draw_ok(&mut terminal, &mut app)?;
    if !running_screen.contains("Downloadingsegments") {
        bail!("TUI selftest: progress text not rendered");
    }
    click(&mut app, ClickId::CancelDownload, &tx)?;
    if app.screen != Screen::Form || app.step != Step::Format {
        bail!("TUI selftest: Cancel did not return to the Format step");
    }

    // Done screen and Home button.
    app.screen = Screen::Done("All done!".to_string());
    app.last_error = None;
    app.progress = None;
    let done_screen = draw_ok(&mut terminal, &mut app)?;
    if !done_screen.contains("Alldone!") {
        bail!("TUI selftest: Done screen text not found");
    }
    click(&mut app, ClickId::NewDownload, &tx)?;
    if app.screen != Screen::Home {
        bail!("TUI selftest: Home button did not return Home");
    }

    // Error screen.
    app.screen = Screen::Done("Run failed".to_string());
    app.last_error = Some("boom".to_string());
    let err_screen = draw_ok(&mut terminal, &mut app)?;
    if !err_screen.contains("Runfailed") {
        bail!("TUI selftest: error screen text not found");
    }

    // Event state machine.
    app.screen = Screen::Running;
    app.last_error = None;
    app.on_ui_event(UiEvent::Stage("st".to_string()));
    app.on_ui_event(UiEvent::ProgressBegin("progress".to_string(), 4));
    app.on_ui_event(UiEvent::ProgressInc(2, "half".to_string()));
    if app.progress.as_ref().map(|p| p.pos) != Some(2) {
        bail!("TUI selftest: progress event did not update");
    }
    app.on_ui_event(UiEvent::ProgressFinish("done".to_string()));
    app.on_ui_event(UiEvent::Done(Ok(())));
    if app.screen != Screen::Done("All done!".to_string()) {
        bail!("TUI selftest: Done event did not change the screen");
    }

    std::fs::remove_dir_all(&tmp_dir).ok();
    println!("TUI selftest OK (home, wizard, mouse clicks, DPAPI profile, state machine)");
    Ok(())
}
