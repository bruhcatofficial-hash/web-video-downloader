use clap::Parser;
use std::path::PathBuf;

/// Web Video Downloader
#[derive(Parser, Debug, Clone)]
#[command(
    name = "web-video-downloader",
    version,
    about = "Download, decrypt, merge, and convert HLS replays",
    long_about = None,
    after_help = "Examples:\n  web-video-downloader.exe \"https://www.youtube.com/watch?v=...\"\n  web-video-downloader.exe \"<replay page URL>\" --cookie \"ko_token=...\"\n  web-video-downloader.exe URL1 URL2 --cookie-file cookies.txt --format mp4,mkv\n  web-video-downloader.exe URL --format original --no-convert\n  web-video-downloader.exe URL --format m4a\n\nSites: YouTube, Bilibili, Vimeo, Dailymotion, TikTok, Twitch, SoundCloud and many more are handled by yt-dlp (auto-detected, can be downloaded with --download-ytdlp). Replay pages with app_id/id and direct .m3u8/.mp4 links use the built-in downloader.\n\nCookie: log in, open DevTools (F12) -> Network, reload, open any API request, and copy the Cookie header (at least ko_token=...).\n\nFormats: mp4 / mkv / mov / ts are remuxed without re-encoding; m4a extracts AAC audio; mp3 re-encodes audio; original keeps the downloaded container (TS or fMP4)."
)]
pub struct Args {
    /// Replay page URL(s), or direct .m3u8 / .mp4 links
    #[arg(value_name = "URL", num_args = 1.., required_unless_present = "urls_file")]
    pub urls: Vec<String>,

    /// Read URLs from a file (one per line; lines starting with # are ignored)
    #[arg(long, value_name = "FILE")]
    pub urls_file: Option<PathBuf>,

    /// Browser cookie string, e.g. "ko_token=xxxxx" (a full Cookie header also works)
    #[arg(long, value_name = "COOKIE")]
    pub cookie: Option<String>,

    /// Read cookies from a file (Netscape cookies.txt, JSON, or a raw cookie string)
    #[arg(long, value_name = "FILE")]
    pub cookie_file: Option<PathBuf>,

    /// Output folder (default: current). A filename works for one video and one format
    #[arg(short, long, value_name = "PATH")]
    pub out: Option<PathBuf>,

    /// Output format(s): mp4 (default), mkv, mov, ts, m4a, mp3, original. Repeat or comma-separate
    #[arg(long, value_delimiter = ',', value_name = "FORMAT")]
    pub format: Vec<String>,

    /// Do not convert; keep the original container (TS or fMP4). Same as --format original
    #[arg(long)]
    pub no_convert: bool,

    /// Override the video title used for the filename
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,

    /// Quality: best / worst / a number such as 720 or 1080p
    #[arg(long, default_value = "best", value_name = "QUALITY")]
    pub quality: String,

    /// Number of HLS segments downloaded in parallel
    #[arg(long, default_value_t = 8, value_name = "N")]
    pub concurrency: usize,

    /// Retries per failed request
    #[arg(long, default_value_t = 4, value_name = "N")]
    pub retries: usize,

    /// Download at most N segments (0 = all; for testing)
    #[arg(long, default_value_t = 0, value_name = "N")]
    pub max_segments: usize,

    /// Path to ffmpeg (default: search PATH, next to the exe, then the cache)
    #[arg(long, value_name = "PATH")]
    pub ffmpeg: Option<PathBuf>,

    /// Download ffmpeg automatically if missing (~120 MB, first run)
    #[arg(long)]
    pub download_ffmpeg: bool,

    /// Also keep the merged .ts file (adds the original format)
    #[arg(long)]
    pub keep_ts: bool,

    /// Keep the temporary segment folder (resume / debug)
    #[arg(long)]
    pub keep_parts: bool,

    /// Re-download and overwrite existing output
    #[arg(long)]
    pub force: bool,

    /// List available lines / qualities / variants, then exit
    #[arg(long)]
    pub list: bool,

    /// Parse and show the playlist and planned outputs, then exit
    #[arg(long)]
    pub dry_run: bool,

    /// Save API responses and playlists to ./web-video-downloader-debug
    #[arg(long)]
    pub debug: bool,

    /// Override the User-Agent header
    #[arg(long, value_name = "UA")]
    pub user_agent: Option<String>,

    /// Site origin (defaults to the URL origin)
    #[arg(long, value_name = "URL")]
    pub host: Option<String>,

    /// App ID (defaults to the app_id query parameter)
    #[arg(long, value_name = "APP_ID")]
    pub app_id: Option<String>,

    /// Live ID (defaults to the id / alive_id query parameter)
    #[arg(long, value_name = "ALIVE_ID")]
    pub alive_id: Option<String>,

    /// Use yt-dlp for supported sites (YouTube, Bilibili, Vimeo, ...). Default: auto
    #[arg(long)]
    pub ytdlp: bool,

    /// Never use yt-dlp (only the built-in HLS/direct downloader)
    #[arg(long)]
    pub no_ytdlp: bool,

    /// Path to yt-dlp (default: search next to the exe, PATH, then the cache)
    #[arg(long, value_name = "PATH")]
    pub ytdlp_path: Option<PathBuf>,

    /// Download yt-dlp automatically if missing
    #[arg(long)]
    pub download_ytdlp: bool,

    /// yt-dlp format selection (e.g. "bv*+ba/b", "22", "bestvideo[height<=720]+bestaudio")
    #[arg(long, value_name = "SELECTOR")]
    pub ytdlp_format: Option<String>,

    /// Download the whole playlist for yt-dlp sites
    #[arg(long)]
    pub ytdlp_playlist: bool,
}
