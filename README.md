# Web Video Downloader

A small Windows downloader for web videos. It handles the replay pages of one
streaming platform directly (HLS replays with AES-128 encryption), and falls
back to [yt-dlp](https://github.com/yt-dlp/yt-dlp) for everything else —
YouTube, Bilibili, Vimeo, Dailymotion, TikTok, Twitch, SoundCloud and the rest
of yt-dlp's long list of sites.

There are two programs in the download:

- `web-video-downloader.exe` — the command line one. Good for scripts, batches
  and multiple output formats.
- `web-video-downloader-tui.exe` — a full screen interface with mouse support.
  Same features, but one setting per page and no arguments to remember.

If you just want to download something, start with the TUI.

## Using the release

Grab the zip from the Releases page and unpack it anywhere. Everything you need
is inside: the two exes, `yt-dlp.exe` and `ffmpeg.exe`.

Double-click `web-video-downloader-tui.exe`, pick **New download**, and you go
through six pages: URL, Cookie, Output, Quality, Format, Download. Paste the
link, leave the rest alone if you're not sure, and you get an MP4 in the
`downloads` folder. You can click anything with the mouse, or use the arrow
keys and Enter.

A few things worth knowing:

- The Cookie page is optional. Public videos don't need it. If a site asks you
  to log in, paste the cookie from your browser there.
- Quality accepts `best`, `worst`, or a height like `720` or `1080p`.
- The Format page is where you choose MP4, MKV, MOV, MPEG-TS, or audio only
  (M4A / MP3).
- The Download page shows progress and has a Cancel button.

There is a longer step-by-step walkthrough in [RELEASE.md](RELEASE.md).

## Using the command line

```powershell
.\web-video-downloader.exe "https://www.youtube.com/watch?v=VIDEO_ID"
```

That writes `<title>.mp4` into the current folder. For anything else:

```powershell
# pick a quality and an output folder
.\web-video-downloader.exe "https://www.youtube.com/watch?v=VIDEO_ID" --quality 720 --out "D:\videos"

# audio only
.\web-video-downloader.exe "https://www.youtube.com/watch?v=VIDEO_ID" --format mp3

# two files from one download
.\web-video-downloader.exe "URL" --format mp4,mkv

# what formats does this page have?
.\web-video-downloader.exe "URL" --list
```

Run `--help` for the full flag list.

## Cookies

Some pages only work when you're logged in. Get the cookie from your browser:

1. Log in and open the page.
2. Press F12, go to the Network tab, reload the page.
3. Click any request, find the `Cookie` header, and copy the whole value.

Give it to the tool with `--cookie "..."` or `--cookie-file cookies.txt`. Both
the Netscape `cookies.txt` format and a plain cookie string work.

In the TUI you can save the cookie as a named profile and pick it from the
**Saved logins** list next time. Those are stored in
`%APPDATA%\web-video-downloader\profiles.json`, with the cookie encrypted by
Windows DPAPI — only your Windows account on this machine can read it back.

Cookies are only ever sent to the site you're downloading from. Nothing is
uploaded anywhere else.

## Formats

| Format | What it does | Needs ffmpeg |
| --- | --- | --- |
| `mp4` | Remux without re-encoding (the default) | only for TS sources |
| `mkv`, `mov` | Remux without re-encoding | yes |
| `ts` | Keep as MPEG-TS | no, for TS sources |
| `m4a` | Audio only, AAC extracted from the video | yes |
| `mp3` | Audio only, converted to MP3 192k | yes |
| `original` | No conversion at all (`--no-convert` does the same) | no |

Downloading several formats at once still only downloads the video once.

## Where files go

| What | Where |
| --- | --- |
| Downloaded videos | your Output folder (TUI default: `downloads`) |
| TUI saved logins | `%APPDATA%\web-video-downloader\profiles.json` |
| Temporary cookie file for yt-dlp | `%LOCALAPPDATA%\web-video-downloader\ytdlp-cookies.txt` |
| Auto-downloaded ffmpeg / yt-dlp | `%LOCALAPPDATA%\web-video-downloader\` |

## What it can and can't do

The built-in downloader handles HLS playlists with AES-128 encryption, MPEG-TS
and fMP4/CMAF, `#EXT-X-BYTERANGE`, master playlists with several qualities,
and resumes from the `.parts` folder if a download is interrupted.

It does not handle SAMPLE-AES or DRM streams, separate audio renditions in a
master playlist, or live streams that haven't produced a replay yet. For other
sites, yt-dlp does the work and brings its own limits.

YouTube with a cookie needs a JavaScript runtime on the machine (Node.js,
Deno, Bun or QuickJS) so yt-dlp can solve YouTube's challenge. If you don't
have one installed and you see `Requested format is not available`, install
Node.js and try again — or download without the cookie.

## Troubleshooting

**"is not Login" / "not logged in"** — the cookie is missing, expired, or from
a different site. Copy a fresh one from a logged-in request on the same site.

**HTTP 403 partway through** — the signed URL expired. Just run it again;
already-downloaded segments are reused.

**"ffmpeg not found"** — keep `ffmpeg.exe` next to the program, or pass
`--ffmpeg PATH`, or run once with `--download-ffmpeg`.

**No audio** — the source probably uses a separate audio rendition, which isn't
supported yet. Try `--debug` to see the playlist.

**Weird filenames** — the filename comes from the page title. Override it with
`--title` or `--out`.

## Building from source

You need Rust 1.80 or newer. The easiest way on Windows is:

```powershell
winget install Rustlang.Rustup
```

Then open a new terminal, clone the repo and build:

```powershell
git clone <repo-url>
cd web-video-downloader
cargo build --release --bins
```

The first build takes a few minutes because it compiles the dependencies. The
binaries end up in `target\release\`:

```text
target\release\web-video-downloader.exe
target\release\web-video-downloader-tui.exe
```

Copy them wherever you like. Put `ffmpeg.exe` and `yt-dlp.exe` next to them if
you want conversion and yt-dlp sites, or let the program fetch them on first
use.

Run the tests with:

```powershell
cargo test --lib
$env:WEB_VIDEO_DOWNLOADER_TUI_SELFTEST = "1"
.\target\release\web-video-downloader-tui.exe
```

If the build fails on Windows with a linker error, install the Visual Studio
Build Tools with the "Desktop development with C++" workload. On Linux or macOS
both binaries compile, but the saved-login feature is Windows-only and ffmpeg/
yt-dlp have to be installed yourself.

The source is laid out like this:

```text
src/api.rs          replay API resolution and URL decryption
src/app.rs          orchestration
src/cli.rs          command-line arguments
src/cookie.rs       cookie parsing
src/download.rs     segment download, AES decryption, concatenation
src/format.rs       output formats
src/hls.rs          m3u8 parsing and variant selection
src/profiles.rs     saved logins (Windows DPAPI)
src/remux.rs        ffmpeg detection and remuxing
src/ui.rs           UI abstraction
src/util.rs         small helpers
src/ytdlp.rs        yt-dlp backend
src/bin/web-video-downloader-tui.rs   TUI entry point
src/tui_render.rs   TUI rendering
src/tui_selftest.rs headless TUI test
```

## License

MIT. `ffmpeg.exe` is a separate FFmpeg build with its own license — see
THIRD_PARTY_NOTICES.txt. Only download things you're allowed to keep.
