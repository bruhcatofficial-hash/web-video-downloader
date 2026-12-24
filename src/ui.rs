use indicatif::{ProgressBar, ProgressStyle};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Ok,
    Warn,
    Error,
}

pub trait Ui: Send + Sync {
    fn log(&self, level: LogLevel, msg: &str);
    fn stage(&self, msg: &str);
    fn progress_begin(&self, label: &str, total: u64);
    fn progress_inc(&self, n: u64, msg: &str);
    fn progress_set_len(&self, total: u64);
    fn progress_finish(&self, msg: &str);
    fn data(&self, text: &str) {
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            self.log(LogLevel::Info, line.trim_end_matches('\r'));
        }
    }
}

/// CLI: print messages directly and use indicatif for progress.
pub struct CliUi {
    pb: Mutex<Option<ProgressBar>>,
}

impl CliUi {
    pub fn new() -> Self {
        Self {
            pb: Mutex::new(None),
        }
    }
}

impl Default for CliUi {
    fn default() -> Self {
        Self::new()
    }
}

impl Ui for CliUi {
    fn log(&self, level: LogLevel, msg: &str) {
        match level {
            LogLevel::Info => println!("[*] {msg}"),
            LogLevel::Ok => println!("[+] {msg}"),
            LogLevel::Warn => eprintln!("[!] {msg}"),
            LogLevel::Error => eprintln!("[x] {msg}"),
        }
    }

    fn stage(&self, msg: &str) {
        println!("[*] {msg}");
    }

    fn progress_begin(&self, label: &str, total: u64) {
        let (pb, template) = if total == 0 {
            let p = ProgressBar::new_spinner();
            p.enable_steady_tick(Duration::from_millis(100));
            (
                p,
                "{spinner:.green} [{elapsed_precise}] {bytes}  {msg}",
            )
        } else {
            (
                ProgressBar::new(total),
                "{spinner:.green} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {pos}/{len}  {msg}",
            )
        };
        pb.set_style(
            ProgressStyle::with_template(template).unwrap_or_else(|_| ProgressStyle::default_bar()),
        );
        pb.set_message(label.to_string());
        if let Ok(mut guard) = self.pb.lock() {
            *guard = Some(pb);
        }
    }

    fn progress_inc(&self, n: u64, msg: &str) {
        if let Ok(guard) = self.pb.lock() {
            if let Some(pb) = guard.as_ref() {
                pb.inc(n);
                if !msg.is_empty() {
                    pb.set_message(msg.to_string());
                }
            }
        }
    }

    fn progress_set_len(&self, total: u64) {
        if let Ok(guard) = self.pb.lock() {
            if let Some(pb) = guard.as_ref() {
                if total > 0 {
                    pb.set_length(total);
                }
            }
        }
    }

    fn progress_finish(&self, msg: &str) {
        let pb = self.pb.lock().ok().and_then(|mut g| g.take());
        if let Some(pb) = pb {
            pb.finish_with_message(msg.to_string());
        }
    }

    fn data(&self, text: &str) {
        print!("{text}");
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
}

/// TUI: send events to the UI thread.
#[derive(Debug)]
pub enum UiEvent {
    Log(LogLevel, String),
    Stage(String),
    ProgressBegin(String, u64),
    ProgressInc(u64, String),
    ProgressSetLen(u64),
    ProgressFinish(String),
    /// Free-form output that should be shown as-is (e.g. yt-dlp list output).
    Data(String),
    /// Sent by the TUI background task when it finishes (ChannelUi never emits this).
    Done(Result<(), String>),
}

#[derive(Clone)]
pub struct ChannelUi {
    tx: UnboundedSender<UiEvent>,
}

impl ChannelUi {
    pub fn new(tx: UnboundedSender<UiEvent>) -> Self {
        Self { tx }
    }
}

impl Ui for ChannelUi {
    fn log(&self, level: LogLevel, msg: &str) {
        let _ = self.tx.send(UiEvent::Log(level, msg.to_string()));
    }

    fn stage(&self, msg: &str) {
        let _ = self.tx.send(UiEvent::Stage(msg.to_string()));
    }

    fn progress_begin(&self, label: &str, total: u64) {
        let _ = self
            .tx
            .send(UiEvent::ProgressBegin(label.to_string(), total));
    }

    fn progress_inc(&self, n: u64, msg: &str) {
        let _ = self
            .tx
            .send(UiEvent::ProgressInc(n, msg.to_string()));
    }

    fn progress_set_len(&self, total: u64) {
        let _ = self.tx.send(UiEvent::ProgressSetLen(total));
    }

    fn progress_finish(&self, msg: &str) {
        let _ = self.tx.send(UiEvent::ProgressFinish(msg.to_string()));
    }

    fn data(&self, text: &str) {
        let _ = self.tx.send(UiEvent::Data(text.to_string()));
    }
}