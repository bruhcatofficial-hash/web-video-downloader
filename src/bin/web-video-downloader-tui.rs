use anyhow::{Context, Result};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::{Frame, Terminal};
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use web_video_downloader::cli::Args;
use web_video_downloader::format::Format;
use web_video_downloader::profiles::ProfileStore;
use web_video_downloader::ui::{ChannelUi, LogLevel, UiEvent};

#[path = "../tui_selftest.rs"]
mod tui_selftest;

#[path = "../tui_render.rs"]
mod tui_render;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    Url,
    Cookie,
    Output,
    Quality,
    Format,
}

impl Step {
    pub(crate) fn index(self) -> usize {
        match self {
            Step::Url => 0,
            Step::Cookie => 1,
            Step::Output => 2,
            Step::Quality => 3,
            Step::Format => 4,
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Step::Url => "URL",
            Step::Cookie => "Cookie",
            Step::Output => "Output",
            Step::Quality => "Quality",
            Step::Format => "Format",
        }
    }

    fn focus_count(self) -> usize {
        match self {
            Step::Url | Step::Output | Step::Quality => 3,
            Step::Cookie => 4,
            Step::Format => 3,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Overlay {
    None,
    ProfilePicker { selected: usize },
    SaveProfile { name: String },
    ConfirmDelete { index: usize },
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Screen {
    Home,
    Form,
    Running,
    Done(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Continue,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ClickId {
    Field(usize),
    Next,
    Back,
    Start,
    Quit,
    OpenProfile,
    CancelDownload,
    NewDownload,
    QuitApp,
    PickerItem(usize),
    PickerSave,
    PickerDelete,
    PickerClose,
    SaveConfirm,
    SaveCancel,
    DeleteYes,
    DeleteNo,
    HomeItem(usize),
    FormatOption(usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ClickTarget {
    pub id: ClickId,
    pub rect: Rect,
}

pub(crate) struct ProgressState {
    pub label: String,
    pub pos: u64,
    pub len: u64,
    pub msg: String,
}

pub(crate) struct App {
    pub(crate) urls: String,
    pub(crate) cookie: String,
    pub(crate) cookie_file: String,
    pub(crate) out_dir: String,
    pub(crate) quality: String,
    pub(crate) format_idx: usize,
    pub(crate) selected_profile: Option<String>,
    pub(crate) profiles: ProfileStore,
    pub(crate) step: Step,
    pub(crate) focus: usize,
    pub(crate) home_selected: usize,
    pub(crate) show_cookie: bool,
    pub(crate) logs: VecDeque<(LogLevel, String)>,
    pub(crate) stage: String,
    pub(crate) progress: Option<ProgressState>,
    pub(crate) screen: Screen,
    pub(crate) overlay: Overlay,
    pub(crate) running: Option<tokio::task::JoinHandle<()>>,
    pub(crate) last_error: Option<String>,
    pub(crate) tick: u64,
    pub(crate) clicks: Vec<ClickTarget>,
}

impl App {
    pub(crate) fn new(profiles: ProfileStore) -> Self {
        let mut app = Self {
            urls: String::new(),
            cookie: String::new(),
            cookie_file: String::new(),
            out_dir: "downloads".to_string(),
            quality: "best".to_string(),
            format_idx: 0,
            selected_profile: None,
            profiles,
            step: Step::Url,
            focus: 0,
            home_selected: 0,
            show_cookie: false,
            logs: VecDeque::new(),
            stage: String::new(),
            progress: None,
            screen: Screen::Home,
            overlay: Overlay::None,
            running: None,
            last_error: None,
            tick: 0,
            clicks: Vec::new(),
        };
        if let Some(w) = app.profiles.load_warning.clone() {
            app.push_log(LogLevel::Warn, &w);
        }
        if !app.profiles.profiles.is_empty() {
            app.overlay = Overlay::ProfilePicker { selected: 0 };
        }
        app
    }

    pub(crate) fn push_log(&mut self, level: LogLevel, msg: &str) {
        for line in msg.lines() {
            self.logs.push_back((level, line.to_string()));
        }
        if msg.is_empty() {
            self.logs.push_back((level, String::new()));
        }
        while self.logs.len() > 2000 {
            self.logs.pop_front();
        }
    }

    fn text_field_mut(&mut self) -> Option<&mut String> {
        match (self.step, self.focus) {
            (Step::Url, 0) => Some(&mut self.urls),
            (Step::Cookie, 0) => Some(&mut self.cookie),
            (Step::Output, 0) => Some(&mut self.out_dir),
            (Step::Quality, 0) => Some(&mut self.quality),
            _ => None,
        }
    }

    pub(crate) fn selected_format(&self) -> Format {
        web_video_downloader::format::tui_formats()[self.format_idx % web_video_downloader::format::tui_formats().len()]
    }

    pub(crate) fn selected_profile_name(&self) -> String {
        self.selected_profile
            .as_ref()
            .and_then(|id| self.profiles.find_by_id(id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "None".to_string())
    }

    fn first_url_parts(&self) -> (Option<String>, Option<String>) {
        let first = self.urls.split_whitespace().next().unwrap_or("");
        if first.is_empty() {
            return (None, None);
        }
        let normalized = if first.starts_with("http://") || first.starts_with("https://") {
            first.to_string()
        } else if first.starts_with("//") {
            format!("https:{first}")
        } else {
            format!("https://{first}")
        };
        let Ok(url) = url::Url::parse(&normalized) else {
            return (None, None);
        };
        let host = url.host_str().map(|s| s.to_string());
        let app_id = url
            .query_pairs()
            .find(|(k, _)| k == "app_id")
            .map(|(_, v)| v.to_string());
        (host, app_id)
    }

    fn default_profile_name(&self) -> String {
        if let Some(id) = &self.selected_profile {
            if let Some(p) = self.profiles.find_by_id(id) {
                return p.name.clone();
            }
        }
        let (host, _) = self.first_url_parts();
        host.unwrap_or_else(|| "My account".to_string())
    }

    fn open_save_profile(&mut self) {
        if self.cookie.trim().is_empty() && self.cookie_file.trim().is_empty() {
            self.push_log(LogLevel::Warn, "Nothing to save: fill in a cookie first");
            return;
        }
        self.overlay = Overlay::SaveProfile {
            name: self.default_profile_name(),
        };
    }

    fn open_profile_picker(&mut self) {
        let sel = self
            .selected_profile
            .as_ref()
            .and_then(|id| {
                self.profiles
                    .profiles
                    .iter()
                    .position(|p| &p.id == id)
            })
            .map(|i| i + 1)
            .unwrap_or(0);
        self.overlay = Overlay::ProfilePicker { selected: sel };
    }

    fn apply_profile(&mut self, id: &str) {
        let Some(p) = self.profiles.find_by_id(id).cloned() else {
            self.push_log(LogLevel::Error, "Profile not found");
            return;
        };
        self.cookie = p.cookie.clone().unwrap_or_default();
        self.cookie_file = p.cookie_file.clone().unwrap_or_default();
        self.selected_profile = Some(p.id.clone());
        self.overlay = Overlay::None;
        self.push_log(LogLevel::Ok, &format!("Applied login profile: {}", p.name));
    }

    fn save_current_profile(&mut self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!("Profile name cannot be empty");
        }
        let (host, app_id) = self.first_url_parts();
        let cookie = if self.cookie.trim().is_empty() {
            None
        } else {
            Some(self.cookie.trim().to_string())
        };
        let cookie_file = if self.cookie_file.trim().is_empty() {
            None
        } else {
            Some(self.cookie_file.trim().to_string())
        };
        if cookie.is_none() && cookie_file.is_none() {
            anyhow::bail!("Both Cookie and Cookie file are empty; nothing to save");
        }
        self.profiles.upsert(
            name,
            host.as_deref().unwrap_or(""),
            app_id.as_deref().unwrap_or(""),
            cookie.as_deref(),
            cookie_file.as_deref(),
        )?;
        let id = self
            .profiles
            .profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .map(|p| p.id.clone());
        self.selected_profile = id;
        self.push_log(LogLevel::Ok, &format!("Saved profile \"{name}\""));
        Ok(())
    }

    fn delete_profile_at(&mut self, index: usize) -> Result<()> {
        let Some(p) = self.profiles.profiles.get(index).cloned() else {
            anyhow::bail!("Profile not found");
        };
        self.profiles.remove_by_id(&p.id)?;
        if self.selected_profile.as_deref() == Some(p.id.as_str()) {
            self.selected_profile = None;
        }
        self.push_log(LogLevel::Ok, &format!("Deleted profile \"{}\"", p.name));
        Ok(())
    }

    fn activate_home(&mut self, _tx: &UnboundedSender<UiEvent>) -> Action {
        match self.home_selected {
            0 => {
                self.screen = Screen::Form;
                self.step = Step::Url;
                self.focus = 0;
                Action::Continue
            }
            1 => {
                self.open_profile_picker();
                Action::Continue
            }
            _ => Action::Quit,
        }
    }

    fn step_next(&mut self) {
        match self.step {
            Step::Url => {
                if self.urls.trim().is_empty() {
                    self.push_log(LogLevel::Error, "Enter at least one URL");
                    return;
                }
                self.step = Step::Cookie;
                self.focus = 0;
            }
            Step::Cookie => {
                self.step = Step::Output;
                self.focus = 0;
            }
            Step::Output => {
                self.step = Step::Quality;
                self.focus = 0;
            }
            Step::Quality => {
                self.step = Step::Format;
                self.focus = 0;
            }
            Step::Format => {}
        }
    }

    fn step_back(&mut self) {
        match self.step {
            Step::Url => {}
            Step::Cookie => {
                self.step = Step::Url;
                self.focus = 0;
            }
            Step::Output => {
                self.step = Step::Cookie;
                self.focus = 0;
            }
            Step::Quality => {
                self.step = Step::Output;
                self.focus = 0;
            }
            Step::Format => {
                self.step = Step::Quality;
                self.focus = 0;
            }
        }
    }

    fn start_task(&mut self, tx: UnboundedSender<UiEvent>) {
        let urls: Vec<String> = self
            .urls
            .split_whitespace()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if urls.is_empty() {
            self.push_log(LogLevel::Error, "Enter at least one URL");
            return;
        }
        let quality = {
            let q = self.quality.trim();
            if q.is_empty() {
                "best".to_string()
            } else {
                q.to_string()
            }
        };
        let out_dir = {
            let d = self.out_dir.trim();
            if d.is_empty() {
                "downloads".to_string()
            } else {
                d.to_string()
            }
        };
        let cookie = {
            let c = self.cookie.trim();
            if c.is_empty() {
                None
            } else {
                Some(c.to_string())
            }
        };
        let cookie_file = {
            let c = self.cookie_file.trim();
            if c.is_empty() {
                None
            } else {
                Some(PathBuf::from(c))
            }
        };
        let args = Args {
            urls,
            urls_file: None,
            cookie,
            cookie_file,
            out: Some(PathBuf::from(out_dir)),
            title: None,
            quality,
            concurrency: 8,
            retries: 4,
            max_segments: 0,
            ffmpeg: None,
            download_ffmpeg: true,
            keep_ts: false,
            keep_parts: false,
            force: false,
            list: false,
            dry_run: false,
            debug: false,
            user_agent: None,
            host: None,
            app_id: None,
            alive_id: None,
            format: vec![self.selected_format().token().to_string()],
            no_convert: false,
            ytdlp: false,
            no_ytdlp: false,
            ytdlp_path: None,
            download_ytdlp: true,
            ytdlp_format: None,
            ytdlp_playlist: false,
        };

        self.logs.clear();
        self.last_error = None;
        self.progress = None;
        self.stage = "Starting…".to_string();
        self.screen = Screen::Running;
        self.overlay = Overlay::None;
        let ui = ChannelUi::new(tx.clone());
        let tx_done = tx;
        let handle = tokio::spawn(async move {
            let result = web_video_downloader::app::run_with_ui(args, &ui).await;
            let _ = tx_done.send(UiEvent::Done(result.map_err(|e| format!("{e:#}"))));
        });
        self.running = Some(handle);
    }

    fn cancel_task(&mut self) {
        if let Some(h) = self.running.take() {
            h.abort();
        }
        self.screen = Screen::Form;
        self.step = Step::Format;
        self.focus = 1;
        self.progress = None;
        self.stage = "Cancelled".to_string();
        self.push_log(
            LogLevel::Warn,
            "Download cancelled. Partial segments stay in the .parts folder and will resume next time.",
        );
    }

    fn on_ui_event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::Log(level, msg) => self.push_log(level, &msg),
            UiEvent::Stage(stage) => {
                if self.screen == Screen::Running {
                    self.stage = stage;
                }
            }
            UiEvent::ProgressBegin(label, total) => {
                if self.screen == Screen::Running {
                    self.progress = Some(ProgressState {
                        label,
                        pos: 0,
                        len: total,
                        msg: String::new(),
                    });
                }
            }
            UiEvent::ProgressInc(n, msg) => {
                if let Some(p) = &mut self.progress {
                    p.pos = p.pos.saturating_add(n);
                    if !msg.is_empty() {
                        p.msg = msg;
                    }
                }
            }
            UiEvent::ProgressSetLen(total) => {
                if let Some(p) = &mut self.progress {
                    p.len = total;
                }
            }
            UiEvent::ProgressFinish(msg) => {
                if let Some(p) = self.progress.take() {
                    let line = format!("{}: {}", p.label, msg);
                    self.push_log(LogLevel::Ok, &line);
                }
            }
            UiEvent::Data(text) => self.push_log(LogLevel::Info, &text),
            UiEvent::Done(result) => {
                if self.screen != Screen::Running {
                    return;
                }
                self.running = None;
                self.progress = None;
                match result {
                    Ok(()) => {
                        self.last_error = None;
                        self.screen = Screen::Done("All done!".to_string());
                    }
                    Err(e) => {
                        self.push_log(LogLevel::Error, &e);
                        self.last_error = Some(e);
                        self.screen = Screen::Done("Run failed".to_string());
                    }
                }
            }
        }
    }

    fn handle_event(&mut self, ev: Event, tx: &UnboundedSender<UiEvent>) -> Action {
        match ev {
            Event::Key(key)
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
            {
                self.handle_key(key, tx)
            }
            Event::Paste(text) => {
                self.handle_paste(&text);
                Action::Continue
            }
            Event::Mouse(mouse) => self.handle_mouse(mouse, tx),
            _ => Action::Continue,
        }
    }

    fn handle_paste(&mut self, text: &str) {
        let cleaned = text.replace(['\r', '\n'], " ");
        if matches!(self.overlay, Overlay::SaveProfile { .. }) {
            if let Overlay::SaveProfile { name } = &mut self.overlay {
                name.push_str(&cleaned);
            }
            return;
        }
        if matches!(self.overlay, Overlay::None) && self.screen == Screen::Form {
            if let Some(field) = self.text_field_mut() {
                field.push_str(&cleaned);
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent, tx: &UnboundedSender<UiEvent>) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            return Action::Quit;
        }
        if !matches!(self.overlay, Overlay::None) {
            return self.handle_overlay_key(key);
        }
        match &self.screen {
            Screen::Home => {
                const HOME_ITEMS: usize = 3;
                match key.code {
                    KeyCode::Up => {
                        self.home_selected = (self.home_selected + HOME_ITEMS - 1) % HOME_ITEMS;
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        self.home_selected = (self.home_selected + 1) % HOME_ITEMS;
                    }
                    KeyCode::BackTab => {
                        self.home_selected = (self.home_selected + HOME_ITEMS - 1) % HOME_ITEMS;
                    }
                    KeyCode::Enter => return self.activate_home(tx),
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => return Action::Quit,
                    _ => {}
                }
                Action::Continue
            }
            Screen::Running => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q')) {
                    self.cancel_task();
                }
                Action::Continue
            }
            Screen::Done(_) => {
                if matches!(key.code, KeyCode::Enter) {
                    self.screen = Screen::Home;
                    self.home_selected = 0;
                    self.progress = None;
                    self.last_error = None;
                    Action::Continue
                } else if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q')) {
                    Action::Quit
                } else {
                    Action::Continue
                }
            }
            Screen::Form => self.handle_form_key(key, tx),
        }
    }

    fn handle_overlay_key(&mut self, key: KeyEvent) -> Action {
        match self.overlay.clone() {
            Overlay::None => Action::Continue,
            Overlay::ProfilePicker { selected } => {
                let n = self.profiles.profiles.len() + 1;
                match key.code {
                    KeyCode::Up => {
                        let s = if selected == 0 { n - 1 } else { selected - 1 };
                        self.overlay = Overlay::ProfilePicker { selected: s };
                    }
                    KeyCode::Down => {
                        self.overlay = Overlay::ProfilePicker {
                            selected: (selected + 1) % n,
                        };
                    }
                    KeyCode::Enter => {
                        if selected == 0 {
                            self.selected_profile = None;
                            self.overlay = Overlay::None;
                            self.push_log(LogLevel::Info, "Not using a login profile");
                        } else if let Some(p) = self.profiles.profiles.get(selected - 1).cloned() {
                            self.apply_profile(&p.id);
                        }
                    }
                    KeyCode::Char('s') | KeyCode::Char('S') => {
                        self.open_save_profile();
                    }
                    KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                        if selected > 0 {
                            self.overlay = Overlay::ConfirmDelete {
                                index: selected - 1,
                            };
                        }
                    }
                    KeyCode::Esc => {
                        self.overlay = Overlay::None;
                    }
                    _ => {}
                }
                Action::Continue
            }
            Overlay::ConfirmDelete { index } => {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                        if let Err(e) = self.delete_profile_at(index) {
                            self.push_log(LogLevel::Error, &format!("Failed to delete profile: {e:#}"));
                        }
                        self.overlay = Overlay::ProfilePicker { selected: 0 };
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        let n = self.profiles.profiles.len() + 1;
                        let s = if index + 1 < n { index + 1 } else { 0 };
                        self.overlay = Overlay::ProfilePicker { selected: s };
                    }
                    _ => {}
                }
                Action::Continue
            }
            Overlay::SaveProfile { mut name } => {
                match key.code {
                    KeyCode::Enter => match self.save_current_profile(&name) {
                        Ok(()) => {
                            self.overlay = Overlay::None;
                        }
                        Err(e) => {
                            self.push_log(LogLevel::Error, &format!("Failed to save profile: {e:#}"));
                            self.overlay = Overlay::SaveProfile { name };
                        }
                    },
                    KeyCode::Esc => {
                        self.overlay = Overlay::None;
                    }
                    KeyCode::Backspace => {
                        name.pop();
                        self.overlay = Overlay::SaveProfile { name };
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        name.push(c);
                        self.overlay = Overlay::SaveProfile { name };
                    }
                    _ => {}
                }
                Action::Continue
            }
        }
    }

    fn handle_form_key(&mut self, key: KeyEvent, tx: &UnboundedSender<UiEvent>) -> Action {
        let count = self.step.focus_count();
        match key.code {
            KeyCode::F(2) => {
                self.show_cookie = !self.show_cookie;
                return Action::Continue;
            }
            KeyCode::Tab | KeyCode::Down => {
                self.focus = (self.focus + 1) % count;
                return Action::Continue;
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.focus = (self.focus + count - 1) % count;
                return Action::Continue;
            }
            KeyCode::Esc => {
                if self.step == Step::Url {
                    self.screen = Screen::Home;
                    self.focus = 0;
                    return Action::Continue;
                }
                self.step_back();
                return Action::Continue;
            }
            _ => {}
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if matches!(key.code, KeyCode::Char('u') | KeyCode::Char('U')) {
                if let Some(f) = self.text_field_mut() {
                    f.clear();
                }
            }
            return Action::Continue;
        }
        if self.step == Step::Format && self.focus == 0 {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    let n = web_video_downloader::format::tui_formats().len();
                    self.format_idx = (self.format_idx + n - 1) % n;
                    return Action::Continue;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.format_idx = (self.format_idx + 1) % web_video_downloader::format::tui_formats().len();
                    return Action::Continue;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Enter => self.enter_on_focus(tx),
            KeyCode::Char(' ') => {
                if let Some(f) = self.text_field_mut() {
                    f.push(' ');
                }
                Action::Continue
            }
            KeyCode::Backspace => {
                if let Some(f) = self.text_field_mut() {
                    f.pop();
                }
                Action::Continue
            }
            KeyCode::Delete if self.step == Step::Cookie && self.focus == 3 => {
                self.selected_profile = None;
                self.push_log(LogLevel::Info, "Cleared the selected profile");
                Action::Continue
            }
            KeyCode::Char('s') | KeyCode::Char('S')
                if self.step == Step::Cookie && self.focus == 3 =>
            {
                self.open_save_profile();
                Action::Continue
            }
            KeyCode::Char(c) => {
                if let Some(f) = self.text_field_mut() {
                    f.push(c);
                }
                Action::Continue
            }
            _ => Action::Continue,
        }
    }

    fn enter_on_focus(&mut self, tx: &UnboundedSender<UiEvent>) -> Action {
        match self.step {
            Step::Url => match self.focus {
                0 => self.focus = 1,
                1 => self.step_next(),
                2 => return Action::Quit,
                _ => {}
            },
            Step::Cookie => match self.focus {
                0 => self.focus = 1,
                1 => self.step_next(),
                2 => self.step_back(),
                3 => self.open_profile_picker(),
                _ => {}
            },
            Step::Output => match self.focus {
                0 => self.focus = 1,
                1 => self.step_next(),
                2 => self.step_back(),
                _ => {}
            },
            Step::Quality => match self.focus {
                0 => self.focus = 1,
                1 => self.step_next(),
                2 => self.step_back(),
                _ => {}
            },
            Step::Format => match self.focus {
                0 => self.focus = 1,
                1 => self.start_task(tx.clone()),
                2 => self.step_back(),
                _ => {}
            },
        }
        Action::Continue
    }

    fn hit_test(&self, column: u16, row: u16) -> Option<ClickId> {
        self.clicks.iter().rev().find_map(|c| {
            let r = c.rect;
            if r.width > 0
                && r.height > 0
                && column >= r.x
                && column < r.x.saturating_add(r.width)
                && row >= r.y
                && row < r.y.saturating_add(r.height)
            {
                Some(c.id)
            } else {
                None
            }
        })
    }

    fn handle_mouse(&mut self, mouse: MouseEvent, tx: &UnboundedSender<UiEvent>) -> Action {
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            if let Some(id) = self.hit_test(mouse.column, mouse.row) {
                return self.click(id, tx);
            }
            return Action::Continue;
        }
        if let Overlay::ProfilePicker { selected } = self.overlay.clone() {
            let n = self.profiles.profiles.len() + 1;
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    self.overlay = Overlay::ProfilePicker {
                        selected: (selected + 1) % n,
                    };
                }
                MouseEventKind::ScrollUp => {
                    let s = if selected == 0 { n - 1 } else { selected - 1 };
                    self.overlay = Overlay::ProfilePicker { selected: s };
                }
                _ => {}
            }
        }
        Action::Continue
    }

    fn click(&mut self, id: ClickId, tx: &UnboundedSender<UiEvent>) -> Action {
        if !matches!(self.overlay, Overlay::None) {
            match (self.overlay.clone(), id) {
                (Overlay::ProfilePicker { .. }, ClickId::PickerItem(idx)) => {
                    if idx == 0 {
                        self.selected_profile = None;
                        self.overlay = Overlay::None;
                        self.push_log(LogLevel::Info, "Not using a login profile");
                    } else if let Some(p) = self.profiles.profiles.get(idx - 1).cloned() {
                        self.apply_profile(&p.id);
                    }
                }
                (Overlay::ProfilePicker { selected }, ClickId::PickerDelete) => {
                    if selected > 0 {
                        self.overlay = Overlay::ConfirmDelete {
                            index: selected - 1,
                        };
                    }
                }
                (Overlay::ProfilePicker { .. }, ClickId::PickerSave) => {
                    self.open_save_profile();
                }
                (Overlay::ProfilePicker { .. }, ClickId::PickerClose) => {
                    self.overlay = Overlay::None;
                }
                (Overlay::SaveProfile { name }, ClickId::SaveConfirm) => {
                    match self.save_current_profile(&name) {
                        Ok(()) => {
                            self.overlay = Overlay::None;
                        }
                        Err(e) => {
                            self.push_log(LogLevel::Error, &format!("Failed to save profile: {e:#}"));
                            self.overlay = Overlay::SaveProfile { name };
                        }
                    }
                }
                (Overlay::SaveProfile { .. }, ClickId::SaveCancel) => {
                    self.overlay = Overlay::None;
                }
                (Overlay::ConfirmDelete { index }, ClickId::DeleteYes) => {
                    if let Err(e) = self.delete_profile_at(index) {
                        self.push_log(LogLevel::Error, &format!("Failed to delete profile: {e:#}"));
                    }
                    self.overlay = Overlay::ProfilePicker { selected: 0 };
                }
                (Overlay::ConfirmDelete { index }, ClickId::DeleteNo) => {
                    let n = self.profiles.profiles.len() + 1;
                    let s = if index + 1 < n { index + 1 } else { 0 };
                    self.overlay = Overlay::ProfilePicker { selected: s };
                }
                _ => {}
            }
            return Action::Continue;
        }
        match &self.screen {
            Screen::Home => match id {
                ClickId::HomeItem(i) => {
                    self.home_selected = i;
                    self.activate_home(tx)
                }
                _ => Action::Continue,
            },
            Screen::Running => {
                if id == ClickId::CancelDownload {
                    self.cancel_task();
                }
                Action::Continue
            }
            Screen::Done(_) => match id {
                ClickId::NewDownload => {
                    self.screen = Screen::Home;
                    self.home_selected = 0;
                    self.progress = None;
                    self.last_error = None;
                    Action::Continue
                }
                ClickId::QuitApp => Action::Quit,
                _ => Action::Continue,
            },
            Screen::Form => match id {
                ClickId::FormatOption(i) => {
                    if self.step == Step::Format && i < web_video_downloader::format::tui_formats().len() {
                        self.format_idx = i;
                        self.focus = 1;
                    }
                    Action::Continue
                }
                ClickId::Field(i) => {
                    if i < self.step.focus_count() {
                        self.focus = i;
                    }
                    Action::Continue
                }
                ClickId::OpenProfile => {
                    if self.step == Step::Cookie {
                        self.focus = 3;
                        self.open_profile_picker();
                    }
                    Action::Continue
                }
                ClickId::Next => {
                    if self.step == Step::Format {
                        self.start_task(tx.clone());
                    } else {
                        self.step_next();
                    }
                    Action::Continue
                }
                ClickId::Back => {
                    self.step_back();
                    Action::Continue
                }
                ClickId::Start => {
                    if self.step == Step::Format {
                        self.start_task(tx.clone());
                    } else if self.step == Step::Quality {
                        self.step_next();
                    }
                    Action::Continue
                }
                ClickId::Quit => Action::Quit,
                _ => Action::Continue,
            },
        }
    }
}

fn draw(f: &mut Frame, app: &mut App) {
    tui_render::draw(f, app);
}

fn init_terminal() -> Result<Terminal<CrosstermBackend<io::Stdout>>> {
    enable_raw_mode().context("Failed to enable terminal raw mode")?;
    let mut stdout = io::stdout();
    if let Err(e) = execute!(
        stdout,
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture
    ) {
        let _ = disable_raw_mode();
        return Err(e).context("Failed to switch terminal screen");
    }
    let backend = CrosstermBackend::new(stdout);
    Terminal::new(backend).context("Failed to create terminal UI")
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) {
    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableBracketedPaste,
        DisableMouseCapture
    );
    let _ = terminal.show_cursor();
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    mut ev_rx: UnboundedReceiver<Event>,
    mut ui_rx: UnboundedReceiver<UiEvent>,
    ui_tx: UnboundedSender<UiEvent>,
) -> Result<()> {
    let mut tick = tokio::time::interval(Duration::from_millis(80));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        terminal.draw(|f| draw(f, app))?;
        tokio::select! {
            _ = tick.tick() => {
                app.tick = app.tick.wrapping_add(1);
            }
            maybe = ev_rx.recv() => {
                let Some(ev) = maybe else { break Ok(()) };
                if app.handle_event(ev, &ui_tx) == Action::Quit {
                    break Ok(());
                }
            }
            Some(ev) = ui_rx.recv() => {
                app.on_ui_event(ev);
            }
        }
    }
}

async fn run() -> Result<()> {
    let store = ProfileStore::load();
    let mut app = App::new(store);
    let mut terminal = init_terminal()?;
    let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    std::thread::spawn(move || loop {
        match event::poll(Duration::from_millis(100)) {
            Ok(true) => match event::read() {
                Ok(ev) => {
                    if ev_tx.send(ev).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            },
            Ok(false) => {}
            Err(_) => break,
        }
    });
    let (ui_tx, ui_rx) = tokio::sync::mpsc::unbounded_channel::<UiEvent>();
    let result = event_loop(&mut terminal, &mut app, ev_rx, ui_rx, ui_tx).await;
    if let Some(h) = app.running.take() {
        h.abort();
    }
    restore_terminal(&mut terminal);
    result
}

#[tokio::main]
async fn main() {
    if std::env::var("WEB_VIDEO_DOWNLOADER_TUI_SELFTEST").is_ok() {
        if let Err(e) = tui_selftest::run_selftest() {
            eprintln!("[x] {e:#}");
            std::process::exit(1);
        }
        return;
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            LeaveAlternateScreen,
            DisableBracketedPaste,
            DisableMouseCapture
        );
        prev(info);
    }));
    if let Err(e) = run().await {
        eprintln!("[x] {e:#}");
        std::process::exit(1);
    }
}
