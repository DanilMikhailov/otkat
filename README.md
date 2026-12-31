<h1 align="center">Otkat</h1>

<p align="center">
  Instant replay, screen recording and a performance overlay for Windows.<br>
  One small program written in Rust. Nothing injected into your game.
</p>

<p align="center">
  <a href="https://github.com/DanilMikhailov/otkat/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/DanilMikhailov/otkat?label=release&color=ff6b5e"></a>
  <img alt="Windows 10 and 11" src="https://img.shields.io/badge/Windows-10%20%7C%2011-3d2459">
  <img alt="Written in Rust" src="https://img.shields.io/badge/Rust-stable-95487a">
</p>

<p align="center">
  <b><a href="https://github.com/DanilMikhailov/otkat/releases/latest/download/otkat.exe">Download otkat.exe</a></b>
  &nbsp;|&nbsp; <a href="README.ru.md">Полное описание на русском</a>
</p>

![The glass panel on the right and the performance overlay in the top left corner](docs/hero.webp)

*Otkat* (Russian for "rollback") keeps the last minutes of your screen in memory. When something worth
keeping happens, press **Alt+F10** and it is already an MP4.

## Record what already happened

- **Instant replay.** Any length you like, 2 minutes by default. **Alt+F11** saves just the last 30 seconds.
- **Regular recording.** **Alt+F9** starts and stops it. It shares its frames with the replay, so running both costs almost
  the same as running one.
- **Hardware encoding.** H.264, HEVC or AV1 on NVIDIA, AMD and Intel graphics. If your card can't do the one you picked,
  Otkat tells you and falls back to H.264.
- **Sound the way you need it.** Any mix of speakers, microphones or individual apps, such as the game without the voice
  chat. Each source has its own volume, and separate tracks are there if you edit.
- **Lively notifications.** A small card slides in with a frame from your clip and its own sound, separate from the Windows
  sound scheme. It never ends up in a recording and doesn't catch the mouse in a game.
- **Knows your games.** It can record only while a game is running, sort clips into folders by game, and switch quality,
  frame rate and sound for each one.

## Keep the good part

<p align="center">
  <img width="38%" src="docs/clips.webp" alt="The clip list with thumbnails">
  <img width="38%" src="docs/trim.webp" alt="The clip page: a preview, a trim bar and marks">
</p>

Press **Alt+F5** when something great happens to leave a mark. Later, open the clip list, click the mark, and
save just that piece.

- **Trimming doesn't re-encode**, so it is instant and loses no quality. A piece starts on a key frame, up to two seconds
  before the point you chose.
- **Marks are chapters** in the MP4, and many players show them.
- **Shrink for chat.** One click makes a copy under 20 MB, or any limit from 10 to 500 MB, and puts it on the clipboard.
- **Rename, watch and delete** without leaving the panel.
- **Automatic cleanup.** Give replays a size limit and the oldest ones go first. Recordings and anything you renamed
  stay. This is off until you turn it on.

## See how the game runs

<p align="center">
  <img width="60%" src="docs/overlay.webp" alt="The overlay: FPS, a frame time graph, GPU and CPU load, temperature, power">
</p>

**Alt+F6** puts FPS, 1% and 0.1% lows and a smooth frame time graph over the game, along with load, clocks, power,
temperature and voltage where your hardware reports them. Choose what to show, where, and in what size and color.

<img align="right" width="290" src="docs/compare.webp" alt="Two benchmark runs compared on one graph">

- **No injection.** Frame times come from Windows itself (ETW, the same source PresentMon uses). Nothing is loaded into
  the game.
- **Benchmark runs.** **Alt+F7** starts and stops a run. Compare two of them on one graph to see what a settings
  change really did. Results also go to a CSV file.
- **Temperatures.** Live graphs in the panel and over the game for the graphics card, its hot spot and memory, the
  processor, the drive and the motherboard. Record a temperature run and compare two of them, and set a heat warning for
  each part. Only a kernel driver can see processor temperature. One button in the settings installs the signed
  [PawnIO](https://pawnio.eu) driver and a small service that reads it. Otkat also understands MSI Afterburner, Core Temp
  and LibreHardwareMonitor if you already run one of them.
- **FPS limit** through the Intel or AMD driver.

<br clear="right">

## A panel made of glass

The panel bends whatever is behind it, using Snell's law with slightly different refraction for red, green and blue.
Drag the slider from air (1.00) through glass (1.52) to diamond (2.42), or switch to matte.

<p align="center">
  <img width="32%" src="docs/glass.webp" alt="Glass, 1.52">
  <img width="32%" src="docs/diamond.webp" alt="Diamond, 2.42">
  <img width="32%" src="docs/matte.webp" alt="Matte glass on a light background">
</p>

## Get started

1. Download [`otkat.exe`](https://github.com/DanilMikhailov/otkat/releases/latest/download/otkat.exe) and run it. It isn't signed, so
   Windows may warn about an unknown publisher the first time.
2. Otkat offers to install itself: it moves to its own folder, adds itself to the Start menu and starts with Windows. Windows
   asks for administrator rights once, for exact FPS. If you refuse, FPS is approximate and everything else works the same.
   Choose **Don't install** to keep it as a single portable file.
3. A red dot by the clock means the screen is being captured. Press **Alt+F10** to save a replay.
4. Clips are in `Videos\Otkat`. Press **Alt+F8** to open the panel and change anything.

| Keys | What they do |
| --- | --- |
| **Alt+F10** | Save the replay |
| **Alt+F11** | Save the last 30 seconds |
| **Alt+F9** | Start or stop recording |
| **Alt+F5** | Leave a mark |
| **Alt+F6** | Show or hide the overlay |
| **Alt+F7** | Start or stop a benchmark run |
| **Alt+F8** | Open the panel |

All settings are in one list behind the gear icon. Every key can be changed. NVIDIA App uses some of the same ones, so change them in one of the two if they clash.

Otkat updates itself from this repository. It downloads a new version on its own and restarts into it once no game or
recording is running and nobody has touched the PC for five minutes. You can turn this off in the settings.

## Languages

English, Deutsch, Español, Français, 中文 and Русский. Otkat starts in the language of your Windows, and you can switch in
the settings. Only the comments in `otkat.ini` and the log stay in Russian.

Translations live in [`src/words.txt`](src/words.txt) and [`src/words_heat.txt`](src/words_heat.txt), one phrase per line and one column per language. Corrections and new
languages are welcome.

## Good to know

- Otkat isn't code-signed, so Windows shows a SmartScreen window when you start a copy downloaded with a browser. Settings →
  Program has a button that stops it for your copy, the same as Unblock in the file's properties. Updates that Otkat
  installs itself don't trigger the window.
- Exact FPS needs a one-time permission from Windows. There is a button for it in the overlay settings.
- With EA anticheat, start Otkat before the game, or it won't be able to count frames.
- The overlay shows up in windowed and borderless games, but not over true exclusive fullscreen.
- HDR highlights come out too bright. Protected video, such as Netflix, records as black.
- A 2 minute replay at the default quality takes about 300 MB of memory per screen.

The pictures on this page come from a test setup, so the numbers in them are examples, not benchmarks.

## Build it yourself

With [Rust](https://rustup.rs) installed:

```
cargo test
cargo build --release
```

The program will be at `target\release\otkat.exe`. What each source file does is described in the
[Russian README](README.ru.md#как-устроено).
