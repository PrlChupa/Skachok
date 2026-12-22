# Skachok

English | [Русский](README.ru.md)

A tiny portable Windows app: paste a link, press Download, get the video or the music.

![App window](assets/screenshot.png)

- **Video:** MP4, MKV, WEBM, from 480p to 4K. Full HD by default.
- **Music:** MP3 (128, 192, 320 kbps), M4A, OPUS, WAV.
- **Sites:** YouTube and others supported by [yt-dlp](https://github.com/yt-dlp/yt-dlp).
- **No installation:** a single exe of about 0.5 MB.
- **Languages:** English and Russian. The app follows the Windows language, and the button in the corner switches it.

## How to use

The [Releases](../../releases/latest) page has two options:

| File | Size | Best for |
|---|---|---|
| `Skachok-Full-Portable.zip` | 52 MB | The full portable version with everything inside. For a USB stick, or if the first download from GitHub fails |
| `Skachok.exe` | 0.5 MB | A single file. It downloads about 52 MB of components the first time you use it |

**The zip:** extract all of it and run `Skachok.exe`. Keep the `SkachokData` folder next to it.

**The exe:** put it in its own folder, because `SkachokData` will appear next to it.

Then paste a link and press Download. Unpacked, the app takes about 120 MB.

You need 64-bit Windows 10 (1803) or later. The app is not signed, so Windows may show a SmartScreen warning on the first run: click "More info", then "Run anyway".

## Good to know

- If a video has no version in the chosen quality, you get the closest one available.
- YouTube offers 2K and 4K only in the VP9 and AV1 codecs. If the default Windows player cannot open them, use VLC or mpv.
- If a site has no WEBM version, the file is saved in another format.
- The app updates itself. It checks GitHub releases when it starts, and the new version runs after a restart.
- yt-dlp updates itself once a day.
- The app looks up the link as soon as you paste it, before you press Download.
- YouTube downloads use 8 connections. Beyond that, your internet connection is the limit, most often Wi-Fi.
- Download only what you have the right to.

## Building

```
cargo build --release
```

The result is `target/release/Skachok.exe`. To test with real downloads:

```
set TEST_URL=<a short video>
set TEST_HD=<a 4K video>
cargo test --release -- --ignored --nocapture
```

To publish a release, raise the version in `Cargo.toml`, build the exe, copy it to `dist`, run `tools/make_portable.py`, and attach three files to the `vX.Y.Z` release: `Skachok.exe`, `Skachok-Full-Portable.zip` and `latest.txt`. Installed copies learn about updates from `latest.txt`.

`tools/make_icon.py` draws the icon.

## Third-party components

The app downloads these from GitHub and runs them as separate programs: [yt-dlp](https://github.com/yt-dlp/yt-dlp), [ffmpeg](https://github.com/eugeneware/ffmpeg-static) (GPL) and [QuickJS-ng](https://github.com/quickjs-ng/quickjs) (MIT). Checksums are verified after each download.
