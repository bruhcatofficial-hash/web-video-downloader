# Web Video Downloader — Release notes

Thanks for trying this. This file explains how to use the prebuilt Windows
build. There's nothing to compile — unzip it and run it.

## What's in the zip

```text
web-video-downloader.exe        command line version
web-video-downloader-tui.exe    full screen version, just double-click it
yt-dlp.exe                      handles YouTube, Bilibili, Vimeo and thousands of other sites
ffmpeg.exe                      converts and remuxes the video
README.md
RELEASE.md                      this file
LICENSE
THIRD_PARTY_NOTICES.txt
examples\urls.txt
examples\cookies.example.txt
```

Unzip it anywhere you like, for example `D:\tools\web-video-downloader`.
Keep the exes together — if you move one of the downloader exes somewhere
else, bring `ffmpeg.exe` and `yt-dlp.exe` along too (or pass their paths
with `--ffmpeg` and `--ytdlp-path`).

The first time you run it, Windows might say "Windows protected your PC". That's
just because the exe isn't signed. Click **More info**, then **Run anyway**.

## The easy way: the TUI

Double-click `web-video-downloader-tui.exe`. If you prefer a terminal:

```powershell
cd D:\tools\web-video-downloader
.\web-video-downloader-tui.exe
```

You'll see a home page with three choices: **New download**, **Saved logins**,
and **Quit**.

Pick New download and fill in one thing per page:

1. **URL** — paste the video page link (or a direct `.m3u8` / `.mp4` link)
2. **Cookie** — skip this unless the site needs you to be logged in
3. **Output** — where to save. `downloads` is fine
4. **Quality** — `best` is fine. Or use `worst`, `720`, `1080p`
5. **Format** — MP4 by default. M4A and MP3 give you audio only
6. **Start download**

The progress page shows how far along it is, and you can cancel from there.

The mouse works everywhere: click a button, click a field, click a format in
the list. If you'd rather use the keyboard, `Tab` and the arrow keys move
between things, `Enter` confirms, and `Esc` goes back a page. `F2` shows a
cookie you've typed in (it's hidden by default), and `Ctrl+U` clears the
current field.

### Saving a login

If a site requires a login, you can store its cookie once and reuse it:

1. Go to the Cookie page and paste the cookie (or a path to a cookies file)
2. Click **Save current**, give it a name, hit Save

Next time, go to **Saved logins** on the home page and click the profile. Or
open the profile list from the Cookie page. To delete one, select it and press
`d`, or click Delete.

The cookies are stored in `%APPDATA%\web-video-downloader\profiles.json`, and
are encrypted with Windows DPAPI, so only your Windows account on this computer
can read them.

### Getting a cookie from the browser

1. Log in to the site in your browser and open the video page
2. Press F12, switch to the Network tab, reload the page
3. Click any request, find the `Cookie` header, and copy the value

Paste the whole thing into the Cookie page. YouTube's cookie is long, and that's
fine.

## The other way: the command line

```powershell
.\web-video-downloader.exe "https://www.youtube.com/watch?v=VIDEO_ID"
```

That saves `<title>.mp4` in the current folder. A few more examples:

```powershell
# a specific quality, into a folder of your choice
.\web-video-downloader.exe "https://www.youtube.com/watch?v=VIDEO_ID" --quality 720 --out "D:\videos"

# just the audio
.\web-video-downloader.exe "https://www.youtube.com/watch?v=VIDEO_ID" --format mp3

# with a cookie
.\web-video-downloader.exe "URL" --cookie "SID=...; HSID=..."

# show what formats exist (doesn't download)
.\web-video-downloader.exe "URL" --list
```

Common flags:

| Flag | What it does |
| --- | --- |
| `--out PATH` | output folder (or a file name for a single video) |
| `--format FMT` | `mp4`, `mkv`, `mov`, `ts`, `m4a`, `mp3`, `original` |
| `--quality Q` | `best`, `worst`, `720`, `1080p`, `#index` |
| `--cookie VALUE` | cookie string |
| `--cookie-file FILE` | a cookies.txt, a JSON export, or a raw cookie string |
| `--ffmpeg PATH` | use your own ffmpeg |
| `--ytdlp-path PATH` | use your own yt-dlp |
| `--download-ffmpeg` | fetch ffmpeg if it's missing (about 120 MB) |
| `--list` | list the available formats |

`--help` prints all of them.

## Where stuff gets saved

| What | Where |
| --- | --- |
| Your videos | the Output folder you picked (TUI default: `downloads`) |
| Saved logins | `%APPDATA%\web-video-downloader\profiles.json` |
| yt-dlp cookie file | `%LOCALAPPDATA%\web-video-downloader\ytdlp-cookies.txt` |
| Downloaded ffmpeg / yt-dlp | `%LOCALAPPDATA%\web-video-downloader\` |

Nothing is uploaded anywhere. Cookies go to the site you're downloading from,
and nowhere else.

## If something goes wrong

**"Requested format is not available"**

This usually means you used a YouTube cookie but don't have a JavaScript
runtime installed. YouTube makes yt-dlp solve a challenge when you're logged
in, and that needs Node.js (or Deno, Bun, QuickJS). Install
[Node.js](https://nodejs.org) and try again — or download without the cookie,
which doesn't need a runtime.

**"HTTP Error 403" from YouTube**

YouTube sometimes blocks anonymous downloads. The tool tries another format
automatically; if it still fails, run it again, or add a browser cookie.

**"is not Login" or a parse error**

The cookie is expired or was copied from the wrong site. Copy a fresh one from
a logged-in request to the same site.

**ffmpeg not found**

Put `ffmpeg.exe` next to the downloader, pass `--ffmpeg PATH`, or run once
with `--download-ffmpeg`.

## Updating

Replace the exes with the ones from the new release. Your saved logins and
caches stay where they are. If you only want to refresh yt-dlp:

```powershell
.\yt-dlp.exe -U
```

## Uninstalling

Delete the folder you unzipped. If you also want to remove the saved logins
and caches, delete `%APPDATA%\web-video-downloader` and
`%LOCALAPPDATA%\web-video-downloader`.
