<p align="center">
  <img src="docs/hero.svg" width="100%" alt="Otkat: instant replay, recording and a performance overlay for Windows. A shooting star crosses the sky, Alt+F10 is pressed a moment later, and a card says the replay is saved.">
</p>

<p align="center">
  <a href="https://github.com/DanilMikhailov/otkat/releases/latest/download/otkat.exe"><img src="docs/download.svg" height="64" alt="Download for Windows"></a>
  <a href="https://github.com/DanilMikhailov/otkat/releases/download/linux/otkat-linux.tar.gz"><img src="docs/download-linux.svg" height="64" alt="Download for Linux"></a>
</p>

<p align="center">
  <a href="https://github.com/DanilMikhailov/otkat/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/DanilMikhailov/otkat?style=flat-square&label=release&color=e0483d"></a>
  <img alt="Windows 10 and 11" src="https://img.shields.io/badge/Windows-10%20%7C%2011-643069?style=flat-square">
  <img alt="Written in Rust" src="https://img.shields.io/badge/Rust-one%20small%20exe-8e4577?style=flat-square">
  <img alt="Six languages" src="https://img.shields.io/badge/languages-6-3d2358?style=flat-square">
</p>

<p align="center">
  <a href="#record-what-already-happened">Record</a> &nbsp;|&nbsp;
  <a href="#keep-the-good-part">Edit</a> &nbsp;|&nbsp;
  <a href="#see-how-the-game-runs">Overlay</a> &nbsp;|&nbsp;
  <a href="#watch-the-heat">Temperatures</a> &nbsp;|&nbsp;
  <a href="#a-panel-made-of-glass">Glass</a> &nbsp;|&nbsp;
  <a href="#get-started">Get started</a> &nbsp;|&nbsp;
  <a href="README.ru.md">На русском</a>
</p>

*Otkat* (Russian for "rollback") keeps the last minutes of your screen in memory. When something worth keeping happens,
press <kbd>Alt</kbd>+<kbd>F10</kbd> and it is already an MP4. Nothing is injected into your game.

<p align="center">
  <img src="docs/hero.webp" width="100%" alt="A tour of the interface: the glass panel, the settings list, sensors and temperature graphs, with the performance overlay in the corner">
</p>

## Record what already happened


| Feature | What you get |
| :-- | :-- |
| **Instant replay** | Any length you like, 2 minutes by default. <kbd>Alt</kbd>+<kbd>F11</kbd> saves just the last 30 seconds. |
| **Regular recording** | <kbd>Alt</kbd>+<kbd>F9</kbd> starts and stops it. It shares frames with the replay, so running both costs almost the same as running one. |
| **Hardware encoding** | H.264, HEVC or AV1 on NVIDIA, AMD and Intel graphics. If your card can't do the one you picked, Otkat tells you and falls back to H.264. |
| **Sound your way** | Any mix of speakers, microphones or single apps, such as the game without the voice chat. Each source has its own volume, and separate tracks are there if you edit. |
| **Knows your games** | Record only while a game is running, sort clips into folders by game, and keep quality, frame rate and sound for each one. |
| **Lively notifications** | A card made of the same glass as the panel rolls in like a drop, with a frame from your clip and its own sound. It never ends up in a recording and doesn't catch the mouse in a game. |

## Keep the good part

<p align="center">
  <img width="38%" src="docs/clips.webp" alt="The clip list with thumbnails">
  <img width="38%" src="docs/trim.webp" alt="The clip page: a preview, a trim bar and marks">
</p>

Press <kbd>Alt</kbd>+<kbd>F5</kbd> when something great happens. Later, open the clip, click the mark and save just that piece.

- **Trim** without re-encoding: instant, with no quality lost.
- **Pick the sound**: one track, your own mix of computer and microphone, or silence, with volume and fades. Listen before you save; the picture is never touched.
- **Marks** become chapters in the MP4.
- **Shrink** for chat: a copy under 20 MB, straight to the clipboard.
- **Clean up** by itself: set a size limit and the oldest replays go first.

<details>
<summary>The fine print</summary>

- A trimmed piece starts on a key frame, up to two seconds before the point you chose.
- The size for chat can be anything from 10 to 500 MB.
- Recordings and clips you renamed are never cleaned up, and cleaning is off until you turn it on.
- You can rename, watch and delete clips without leaving the panel.

</details>

## See how the game runs

<p align="center">
  <img src="docs/overlay.webp" width="100%" alt="The overlay in motion: FPS, average and 1% low, a frame time graph, temperatures, graphics card and processor load">
</p>

<kbd>Alt</kbd>+<kbd>F6</kbd> puts FPS, 1% and 0.1% lows and a smooth frame time graph over the game, along with load, clocks, power,
temperature and voltage where your hardware reports them. Choose what to show, where, and in what size and color.

<img align="right" width="34%" src="docs/compare.webp" alt="Two benchmark runs compared on one graph">

**No injection.** Frame times come from Windows itself (ETW, the same source PresentMon uses).

**Benchmark runs.** <kbd>Alt</kbd>+<kbd>F7</kbd> starts and stops a run. Compare two on one graph to see what a settings change really
did. Results also go to a CSV file.

**FPS limit** through the Intel or AMD driver.

<br clear="right">

## Watch the heat

Live graphs for the graphics card, its hot spot and memory, the processor, the drive and the motherboard, in the panel and over
the game.

- **Your choice of sensors**, from 5 minutes to 2 hours on the graph.
- **Temperature runs** to compare before and after new thermal paste or a fan curve.
- **Heat warnings** with a separate limit for each part.

Only a kernel driver can see processor temperature. One switch installs the signed [PawnIO](https://pawnio.eu) driver and a small
service that reads it. MSI Afterburner, Core Temp and LibreHardwareMonitor work too, if you already run one of them.

## A panel made of glass

The panel bends whatever is behind it, using Snell's law with slightly different refraction for red, green and blue.
Drag the slider from air through glass to diamond, or switch to matte.

| Glass, 1.52 | Diamond, 2.42 | Matte |
| :-: | :-: | :-: |
| <img src="docs/glass.webp" alt="Clear glass panel over a sunset"> | <img src="docs/diamond.webp" alt="The same panel with diamond refraction and rainbow edges"> | <img src="docs/matte.webp" alt="Matte panel on a light background"> |

## Get started

1. **Download** [`otkat.exe`](https://github.com/DanilMikhailov/otkat/releases/latest/download/otkat.exe) and run it.
2. **Install** with one button. Otkat moves to its own folder, appears in the Start menu and starts with Windows. Or keep it as a
   single portable file.
3. **Allow exact FPS** when Windows asks for administrator rights. It asks once. If you refuse, FPS is approximate and everything
   else works the same.
4. **Play.** A red dot by the clock means the screen is being captured. Clips land in `Videos\Otkat`.

> [!NOTE]
> Otkat isn't code-signed, so Windows may show a SmartScreen window the first time. Settings → Program has a button that stops it for
> your copy, the same as Unblock in the file's properties.

| Keys | What they do |
| :-- | :-- |
| <kbd>Alt</kbd>+<kbd>F10</kbd> | Save the replay |
| <kbd>Alt</kbd>+<kbd>F11</kbd> | Save the last 30 seconds |
| <kbd>Alt</kbd>+<kbd>F9</kbd> | Start or stop recording |
| <kbd>Alt</kbd>+<kbd>F5</kbd> | Leave a mark |
| <kbd>Alt</kbd>+<kbd>F6</kbd> | Show or hide the overlay |
| <kbd>Alt</kbd>+<kbd>F7</kbd> | Start or stop a benchmark run |
| <kbd>Alt</kbd>+<kbd>F8</kbd> | Open the panel |

Every key can be changed. NVIDIA App uses some of the same ones, so change them in one of the two if they clash.

### On Linux

**Download** [`otkat-linux.tar.gz`](https://github.com/DanilMikhailov/otkat/releases/download/linux/otkat-linux.tar.gz), unpack it and run `otkat`. [Full instructions](linux/README.md) are in Russian. It has the same glass panel, replays, recording, clip trimming and automatic updates, but no performance overlay yet.

## How it works

```mermaid
flowchart LR
  A[Screen and sound] --> B[Graphics card encodes]
  B --> C[(Last minutes in memory)]
  B --> D[Regular recording]
  C -- Alt+F10 --> E[MP4]
  D --> E
```

**Updates** come from this repository by themselves. Otkat downloads a new version and restarts into it once no game or recording is
running and nobody has touched the PC for five minutes. You can turn this off.

**Languages:** English, Deutsch, Español, Français, 中文 and Русский. Otkat starts in the language of your Windows. Translations live in
[`src/words.txt`](src/words.txt) and [`src/words_heat.txt`](src/words_heat.txt), one phrase per line. Corrections and new languages are
welcome.

## Good to know

> [!IMPORTANT]
> With EA anticheat, start Otkat before the game, or it won't be able to count frames.

<details>
<summary>Limits and memory use</summary>

- The overlay shows up in windowed and borderless games, but not over true exclusive fullscreen.
- HDR highlights come out too bright. Protected video, such as Netflix, records as black.
- A 2 minute replay at the default quality takes about 300 MB of memory per screen.
- A game's anticheat may object to the PawnIO driver. It is installed only if you ask for it.
- Comments in `otkat.ini` and the log are in Russian.

</details>

<details>
<summary>Build it yourself</summary>

With [Rust](https://rustup.rs) installed:

```
cargo test
cargo build --release
```

The program will be at `target\release\otkat.exe`. What each source file does is described in the
[Russian README](README.ru.md#как-устроено).

</details>

*The pictures come from a test setup, so the numbers in them are examples, not benchmarks.*
