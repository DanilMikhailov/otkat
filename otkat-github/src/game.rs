//! Какая игра сейчас запущена. От этого зависят съёмка, звук и имя файла.

use crate::{CONFIG, config::Config, log, ring::SEC, video::now};
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    sync::Mutex,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
        System::Threading::*,
        UI::{
            Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, PWSTR, w},
};

/// Бывают во весь экран, но играми не бывают: оболочка Windows, снимки экрана, браузеры, плееры, магазины игр.
const NOT_GAMES: &str = " explorer applicationframehost searchhost startmenuexperiencehost shellexperiencehost lockapp \
    snippingtool screenclippinghost screensketch sharex lightshot greenshot \
    chrome msedge firefox opera browser brave vivaldi chromium \
    vlc mpc-hc mpc-hc64 mpc-be mpc-be64 mpv potplayermini potplayermini64 kmplayer kmplayer64 video.ui kodi spotify \
    microsoft.media.player photos microsoft.photos powerpnt mstsc vmware virtualboxvm obs64 \
    zoom ms-teams discord telegram whatsapp viber skype slack teamspeak teamspeak_client ts3client_win64 mumble \
    steam steamwebhelper epicwebhelper eadesktop galaxyclient battle.net playnite.fullscreenapp ";
/// А по этим частям имени видно, что программа лежит рядом с игрой, но это не она.
const HELPERS: [&str; 6] = ["launch", "anticheat", "crashhandler", "crashreport", "setup", "install"];
/// В этих папках магазины держат игры, поэтому их узнаём и в окне.
const HOMES: [&str; 5] = [r"\steamapps\common\", r"\xboxgames\", r"\gog galaxy\games\", r"\ea games\", r"\epic games\"];
/// Сколько секунд подряд игра должна быть на переднем плане: мелькнувшая заставка не в счёт.
const SURE: u32 = 3;
/// Сколько свёрнутая игра ещё считается запущенной.
const AWAY: i64 = 60 * SEC;
/// Сколько после игры хранится её повтор, если вне игр съёмка стоит.
const KEPT: i64 = 5 * 60 * SEC;

struct Game {
    name: String,
    program: Program,
    /// Когда её окно видели в последний раз.
    seen: i64,
    on: bool,
}

struct Program {
    window: isize,
    pid: u32,
    path: PathBuf,
}

static GAME: Mutex<Option<Game>> = Mutex::new(None);

/// Смотрит, что на переднем плане. Вызывается раз в секунду.
pub fn look() {
    /// Программа, похожая на игру, и сколько секунд подряд она впереди.
    static STREAK: Mutex<(u32, u32)> = Mutex::new((0, 0));
    let cfg = CONFIG.lock().unwrap().clone();
    let front = unsafe { Program::of(GetForegroundWindow()) }.filter(|p| p.is_game(&cfg));
    let mut streak = STREAK.lock().unwrap();
    let pid = front.as_ref().map_or(0, |p| p.pid);
    *streak = (pid, if pid == streak.0 { streak.1 + 1 } else { 1 });

    let mut game = GAME.lock().unwrap();
    game.take_if(|g| listed(&cfg.skip, &g.program.path)); // её только что назвали не игрой
    match (&mut *game, front) {
        (Some(g), Some(p)) if g.program.pid == p.pid => {
            (g.program, g.seen, g.on) = (p, now(), true); // окно могло и смениться
        }
        (_, Some(program)) if streak.1 >= SURE => {
            let name = clean(&unsafe { title(HWND(program.window as _)) });
            let name = if name.is_empty() { clean(&stem(&program.path)) } else { name };
            log(format!("Игра: {name}, {}", exe(&program.path)));
            *game = Some(Game { name, program, seen: now(), on: true });
        }
        (Some(g), _) => unsafe {
            let window = HWND(g.program.window as _);
            if IsWindow(Some(window)).as_bool() && !IsIconic(window).as_bool() {
                g.seen = now();
            }
            g.on = now() - g.seen < AWAY && path(g.program.pid).as_ref() == Some(&g.program.path);
        },
        _ => {}
    }
}

/// Идёт ли игра.
pub fn on() -> bool {
    GAME.lock().unwrap().as_ref().is_some_and(|g| g.on)
}

/// Программа, чей звук — это звук игры.
pub fn pid() -> Option<u32> {
    GAME.lock().unwrap().as_ref().filter(|g| g.on).map(|g| g.program.pid)
}

/// Имя файла игры, которая идёт сейчас.
pub fn running() -> Option<String> {
    GAME.lock().unwrap().as_ref().filter(|g| g.on).map(|g| exe(&g.program.path))
}

/// То же, но и для той, что недавно закрылась.
pub fn latest() -> Option<String> {
    GAME.lock().unwrap().as_ref().map(|g| exe(&g.program.path))
}

/// Окно игры, которая идёт сейчас.
pub fn window() -> Option<HWND> {
    GAME.lock().unwrap().as_ref().filter(|g| g.on).map(|g| HWND(g.program.window as _))
}

/// Программа на переднем плане, если это не мы сами.
pub fn front() -> Option<u32> {
    unsafe { Program::of(GetForegroundWindow()) }.map(|p| p.pid)
}

/// Название игры, которая идёт сейчас или попала в ролик, начатый в момент `start`.
pub fn name(start: i64) -> Option<String> {
    GAME.lock().unwrap().as_ref().filter(|g| g.on || g.seen > start).map(|g| g.name.clone())
}

/// Игра закончилась так давно, что её повтор уже не нужен.
pub fn stale() -> bool {
    GAME.lock().unwrap().as_ref().is_none_or(|g| !g.on && now() - g.seen > KEPT)
}

/// Программы, у которых есть окно, и считаем ли мы их играми. Ниже — упомянутые в настройках, но не запущенные.
pub fn programs(cfg: &Config) -> Vec<(String, bool)> {
    unsafe extern "system" fn each(window: HWND, list: LPARAM) -> BOOL {
        (*(list.0 as *mut Vec<HWND>)).push(window);
        true.into()
    }
    let mut windows: Vec<HWND> = vec![];
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut windows as isize)) };
    let system = std::env::var("SystemRoot").unwrap_or_default().to_lowercase();
    let current = pid();
    let mut found: Vec<(String, bool)> = windows
        .into_iter()
        .filter(|w| unsafe { IsWindowVisible(*w).as_bool() && !title(*w).is_empty() })
        .filter_map(|w| unsafe { Program::of(w) })
        .filter(|p| !p.path.to_string_lossy().to_lowercase().starts_with(&system))
        .map(|p| (exe(&p.path), Some(p.pid) == current || p.known(cfg)))
        .collect();
    found.sort_by_key(|(name, on)| (name.to_lowercase(), !on));
    found.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    for (list, on) in [(&cfg.games, true), (&cfg.skip, false)] {
        for name in list {
            if !found.iter().any(|(n, _)| n.to_lowercase() == name.to_lowercase()) {
                found.push((name.clone(), on));
            }
        }
    }
    found
}

/// Имя файла программы: game.exe.
pub fn exe(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into()
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into()
}

/// Где лежит программа. None — она уже закрылась.
pub fn path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut text, mut len) = ([0; 1024], 1024);
        let got = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(text.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        got.ok()?;
        Some(OsString::from_wide(&text[..len as usize]).into())
    }
}

fn listed(list: &[String], path: &Path) -> bool {
    let name = exe(path).to_lowercase();
    list.iter().any(|n| n.to_lowercase() == name)
}

unsafe fn title(window: HWND) -> String {
    let mut text = [0; 200];
    let len = GetWindowTextW(window, &mut text);
    String::from_utf16_lossy(&text[..len as usize])
}

/// Делает из заголовка окна имя для файла и папки.
// ponytail: название берём один раз, при запуске игры. Если она пишет в заголовок лишнее — завести в otkat.ini свои имена.
fn clean(title: &str) -> String {
    let good = |c: char| if c.is_control() || r#"<>:"/\|?*™®©"#.contains(c) { ' ' } else { c };
    let words: String = title.replace("(TM)", " ").chars().map(good).collect();
    let short: String = words.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    short.trim_matches(['.', ' ']).into() // с точкой на конце Windows папку не создаст
}

impl Program {
    unsafe fn of(window: HWND) -> Option<Self> {
        let mut pid = 0;
        // Окно игры из Microsoft Store может лежать внутри чужого, системного.
        let inner = FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), None);
        GetWindowThreadProcessId(inner.unwrap_or(window), Some(&mut pid));
        let path = (pid != 0 && pid != GetCurrentProcessId()).then(|| path(pid))??;
        Some(Self { window: window.0 as isize, pid, path })
    }

    fn is_game(&self, cfg: &Config) -> bool {
        self.known(cfg) || !self.excluded(cfg) && unsafe { self.fills_the_screen() }
    }

    /// Игра, даже если она сейчас в окне: так сказал пользователь или она лежит среди игр.
    fn known(&self, cfg: &Config) -> bool {
        let path = self.path.to_string_lossy().to_lowercase();
        listed(&cfg.games, &self.path) || !self.excluded(cfg) && HOMES.iter().any(|home| path.contains(home))
    }

    fn excluded(&self, cfg: &Config) -> bool {
        let name = stem(&self.path).to_lowercase();
        listed(&cfg.skip, &self.path)
            || NOT_GAMES.contains(&format!(" {name} "))
            || HELPERS.iter().any(|part| name.contains(part))
    }

    unsafe fn fills_the_screen(&self) -> bool {
        if SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN) {
            return true;
        }
        let window = HWND(self.window as _);
        // Обычное окно, развёрнутое на экран со скрытой панелью задач, тоже его закрывает. Но у него есть заголовок
        // или, если он нарисован самой программой, хотя бы край, за который окно растягивают.
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        if style & WS_CAPTION.0 == WS_CAPTION.0 || style & WS_THICKFRAME.0 != 0 {
            return false;
        }
        let (mut r, mut screen) =
            (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        if GetWindowRect(window, &mut r).is_err() || !GetMonitorInfoW(monitor, &mut screen).as_bool() {
            return false;
        }
        let s = screen.rcMonitor;
        r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_files() {
        for (title, name) in [
            ("The Witcher 3: Wild Hunt", "The Witcher 3 Wild Hunt"),
            ("Tom Clancy's Rainbow Six® Siege", "Tom Clancy's Rainbow Six Siege"),
            ("  VALORANT  ", "VALORANT"),
            (r"..\..\Windows\System32", r"Windows System32"),
            ("Мир танков", "Мир танков"),
            ("League of Legends (TM) Client", "League of Legends Client"),
            ("...", ""),
        ] {
            assert_eq!(clean(title), name);
        }
        assert_eq!(clean(&"я".repeat(500)).chars().count(), 60);
    }

    #[test]
    fn who_is_a_game() {
        let is = |path: &str, cfg: &Config| Program { window: 0, pid: 0, path: path.into() }.known(cfg);
        let mut cfg = Config::default();
        let steam = r"D:\SteamLibrary\steamapps\common\Dota 2\dota2.exe";
        assert!(is(steam, &cfg) && !is(r"C:\Games\Indie\indie.exe", &cfg));
        cfg.games = vec!["INDIE.exe".into(), "chrome.exe".into()];
        cfg.skip = vec!["dota2.exe".into()];
        assert!(is(r"C:\Games\Indie\indie.exe", &cfg) && !is(steam, &cfg));
        assert!(is(r"C:\Chrome\chrome.exe", &cfg)); // слово пользователя сильнее нашего списка
        let excluded = |path: &str| Program { window: 0, pid: 0, path: path.into() }.excluded(&Config::default());
        assert!(excluded(r"C:\Chrome\Chrome.exe") && excluded(r"C:\a\vlc.exe") && !excluded(r"C:\a\lc.exe"));
        let battlefield = r"D:\Steam\steamapps\common\Battlefield 1";
        assert!(
            is(&format!(r"{battlefield}\bf1.exe"), &cfg) && !is(&format!(r"{battlefield}\EALaunchHelper.exe"), &cfg)
        );
        assert!(excluded(r"C:\TeamSpeak\TeamSpeak.exe") && !excluded(r"C:\Games\CrashBandicoot.exe"));
    }
}
