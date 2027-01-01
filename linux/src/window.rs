//! Окно поверх всего, даже полноэкранной игры. Под Wayland оно тоже открывается через XWayland: такое окно система
//! держит выше остальных на любом рабочем столе, а своего общего способа у Wayland нет.

use crate::{
    canvas::Canvas,
    desk,
    glass::{Backdrop, Drop as Bead, Slab, compose},
    log,
};
use std::{
    env,
    error::Error,
    io::Read,
    os::fd::AsRawFd,
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT,
    connection::{Connection, RequestConnection},
    protocol::{
        Event,
        randr::ConnectionExt as _,
        shape::{self, ConnectionExt as _},
        xproto::*,
    },
    resource_manager,
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};
use zbus::{OwnedVariant, Variant};

type Any<T> = Result<T, Box<dyn Error>>;

/// Экран: имя и место в пикселях X11.
#[derive(Clone, Debug)]
struct Screen {
    name: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// Снимок экрана: имя, размер и точки RGB.
struct Shot {
    name: String,
    size: (usize, usize),
    dots: Vec<[f32; 3]>,
}

/// Куда поставить окно: размер в точках макета и место по свободному месту экрана (ширина, высота, масштаб).
type Pair = (f32, f32);

pub struct Want {
    pub size: (f32, f32),
    pub margin: f32,
    pub place: fn(Pair, Pair) -> Pair,
    /// Принимает ли мышь и клавиатуру.
    pub live: bool,
}

pub struct Window {
    x: RustConnection,
    id: u32,
    /// Прозрачная подложка на весь экран: щелчок по ней — это щелчок мимо панели.
    veil: Option<u32>,
    gc: u32,
    focus: Option<u32>,
    pub unit: f32,
    pub canvas: Canvas,
    pub backdrop: Backdrop,
    slab: Option<(Slab, Vec<[f32; 4]>)>,
    /// Смешивает ли окна сама система. Если нет, прозрачное рисуем сами поверх снимка.
    under: Option<Vec<[f32; 3]>>,
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(focus) = self.focus {
            let _ = self.x.set_input_focus(InputFocus::POINTER_ROOT, focus, 0u32);
        }
        for id in [Some(self.id), self.veil].into_iter().flatten() {
            let _ = self.x.destroy_window(id);
        }
        let _ = self.x.sync();
    }
}

impl Window {
    pub fn open(want: &Want) -> Any<Self> {
        let (x, number) = x11rb::connect(None)?;
        let root = x.setup().roots[number].clone();
        let screens = screens(&x, root.root)?;
        let shot = shot();
        let named = shot.as_ref().and_then(|s| screens.iter().find(|m| m.name == s.name));
        let mouse = x.query_pointer(root.root)?.reply()?;
        let (mx, my) = (mouse.root_x as i32, mouse.root_y as i32);
        let near = screens.iter().find(|m| (m.x..m.x + m.w).contains(&mx) && (m.y..m.y + m.h).contains(&my));
        let screen = named.or(near).or(screens.first()).ok_or("нет экранов")?.clone();

        let dpi = resource_manager::new_from_default(&x).ok().and_then(|r| r.get_value::<f32>("Xft.dpi", "").ok()?);
        let field = (screen.w as f32, screen.h as f32);
        // На маленьком экране панель уменьшаем, чтобы влезла целиком.
        let unit = (dpi.unwrap_or(96.0) / 96.0).clamp(1.0, 4.0).min(field.1 / want.size.1);
        let size = ((want.size.0 * unit).ceil() as usize, (want.size.1 * unit).ceil() as usize);
        let at = (want.place)(field, (size.0 as f32, size.1 as f32));
        let at = (screen.x + at.0 as i32, screen.y + at.1 as i32);

        let deep = root.allowed_depths.iter().find(|d| d.depth == 32);
        let visual = deep.and_then(|d| d.visuals.iter().find(|v| v.class == VisualClass::TRUE_COLOR));
        let visual = visual.ok_or("экран без прозрачности")?.visual_id;
        let manager = x.intern_atom(false, format!("_NET_WM_CM_S{number}").as_bytes())?.reply()?.atom;
        let mixed = x.get_selection_owner(manager)?.reply()?.owner != 0;
        if !mixed && !want.live && shot.is_none() && wayland() {
            return Err("окно не будет прозрачным".into());
        }

        let part = crop(&x, root.root, &screen, shot, at, size);
        let under = if mixed { None } else { part.clone() };
        let map = x.generate_id()?;
        x.create_colormap(ColormapAlloc::NONE, map, root.root, visual)?;
        let events = EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::LEAVE_WINDOW
            | EventMask::KEY_PRESS;
        let look = CreateWindowAux::new().override_redirect(1).background_pixel(0).border_pixel(0).colormap(map);
        let look = if want.live { look.event_mask(events) } else { look };
        let veil = if want.live {
            let veil = x.generate_id()?;
            let (sx, sy, w, h) = (screen.x as i16, screen.y as i16, screen.w as u16, screen.h as u16);
            if mixed {
                x.create_window(32, veil, root.root, sx, sy, w, h, 0, WindowClass::INPUT_OUTPUT, visual, &look)?;
            } else {
                let look = CreateWindowAux::new().override_redirect(1).event_mask(EventMask::BUTTON_PRESS);
                let (depth, visual) = (COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT);
                x.create_window(depth, veil, root.root, sx, sy, w, h, 0, WindowClass::INPUT_ONLY, visual, &look)?;
            }
            x.map_window(veil)?;
            Some(veil)
        } else {
            None
        };
        let id = x.generate_id()?;
        let (w, h) = (size.0 as u16, size.1 as u16);
        x.create_window(
            32,
            id,
            root.root,
            at.0 as i16,
            at.1 as i16,
            w,
            h,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &look,
        )?;
        x.change_property8(PropMode::REPLACE, id, AtomEnum::WM_NAME, AtomEnum::STRING, b"Otkat")?;
        x.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, b"otkat\0otkat\0")?;
        // По виду окна система понимает, что это не обычная программа, и не анимирует его.
        let atom = |name: &[u8]| Ok::<_, Box<dyn Error>>(x.intern_atom(false, name)?.reply()?.atom);
        let kind =
            atom(if want.live { b"_NET_WM_WINDOW_TYPE_POPUP_MENU" } else { b"_NET_WM_WINDOW_TYPE_NOTIFICATION" })?;
        x.change_property32(PropMode::REPLACE, id, atom(b"_NET_WM_WINDOW_TYPE")?, AtomEnum::ATOM, &[kind])?;
        let gc = x.generate_id()?;
        x.create_gc(gc, id, &CreateGCAux::new())?;
        if !want.live {
            // Мышь проходит сквозь карточку в игру.
            x.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, id, 0, 0, &[])?;
        }
        x.flush()?;
        let canvas = Canvas::new(size, unit, want.margin);
        let backdrop = Backdrop::new(size, part, unit);
        Ok(Self { x, id, veil, gc, focus: None, unit, canvas, backdrop, slab: None, under })
    }

    /// Показывает окно. Первый кадр уже должен быть нарисован в `draw`.
    pub fn show(&mut self, live: bool) -> Any<()> {
        self.x.map_window(self.id)?;
        self.x.configure_window(self.id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
        if live {
            self.focus = Some(self.x.get_input_focus()?.reply()?.focus);
            self.x.sync()?;
            self.x.set_input_focus(InputFocus::POINTER_ROOT, self.id, 0u32)?;
        }
        self.x.flush()?;
        Ok(())
    }

    /// Рисует стекло, буквы из `canvas` и капли поверх. Само стекло пересчитываем, только когда оно поменялось.
    pub fn draw(&mut self, how: &Slab, beads: &[Bead], shown: f32) -> Any<()> {
        if self.slab.as_ref().is_none_or(|(known, _)| known != how) {
            self.slab = Some((*how, how.draw(&self.backdrop)));
        }
        let slab = &self.slab.as_ref().unwrap().1;
        let mut dots = compose(slab, &self.canvas, beads, how, shown);
        if let Some(under) = &self.under {
            for (dot, c) in dots.as_chunks_mut::<4>().0.iter_mut().zip(under) {
                let left = 255 - dot[3] as u32;
                (0..3).for_each(|i| dot[i] = (dot[i] as u32 + (c[2 - i] * left as f32) as u32).min(255) as u8);
            }
        }
        // Одним куском большая картинка в запрос X11 может не влезть.
        let line = self.canvas.size.0 * 4;
        let rows = ((self.x.maximum_request_bytes() - 64) / line).clamp(1, 4096);
        for (i, part) in dots.chunks(rows * line).enumerate() {
            let (w, h, y) = (self.canvas.size.0 as u16, (part.len() / line) as u16, (i * rows) as i16);
            self.x.put_image(ImageFormat::Z_PIXMAP, self.id, self.gc, w, h, 0, y, 0, 32, part)?;
        }
        self.x.sync()?; // не копим кадры, если система не успевает
        Ok(())
    }

    /// Следующее событие; второе — пришло ли оно с подложки.
    pub fn event(&self) -> Any<Option<(Event, bool)>> {
        let from = |e: &Event| matches!(e, Event::ButtonPress(b) if Some(b.event) == self.veil);
        Ok(self.x.poll_for_event()?.map(|e| (from(&e), e)).map(|(veil, e)| (e, veil)))
    }

    /// Ждёт события, но не дольше.
    pub fn wait(&self, long: Duration) {
        let mut fd = libc::pollfd { fd: self.x.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut fd, 1, long.as_millis() as i32) };
    }

    /// Название клавиши по её номеру.
    pub fn key(&self, code: u8) -> u32 {
        let map = self.x.get_keyboard_mapping(code, 1).ok().and_then(|m| m.reply().ok());
        map.and_then(|m| m.keysyms.first().copied()).unwrap_or(0)
    }
}

fn wayland() -> bool {
    env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

/// Экраны, основной первым.
fn screens(x: &RustConnection, root: u32) -> Any<Vec<Screen>> {
    let mut all = vec![];
    for m in x.randr_get_monitors(root, true)?.reply()?.monitors {
        let name = String::from_utf8_lossy(&x.get_atom_name(m.name)?.reply()?.name).into_owned();
        let screen = Screen { name, x: m.x as i32, y: m.y as i32, w: m.width as i32, h: m.height as i32 };
        all.insert(if m.primary { 0 } else { all.len() }, screen);
    }
    Ok(all)
}

/// Имена экранов слева направо.
pub fn order() -> Vec<String> {
    let all =
        x11rb::connect(None).map_err(Into::into).and_then(|(x, number)| screens(&x, x.setup().roots[number].root));
    let mut all = all.unwrap_or_default();
    all.sort_by_key(|s| (s.x, s.y));
    all.into_iter().map(|s| s.name).collect()
}

/// Кусок экрана под окном. Что за краем, повторяет крайние точки.
fn crop(
    x: &RustConnection,
    root: u32,
    screen: &Screen,
    shot: Option<Shot>,
    at: (i32, i32),
    size: (usize, usize),
) -> Option<Vec<[f32; 3]>> {
    let shot = match shot {
        Some(shot) => shot,
        None if wayland() => return None, // XWayland не видит чужих окон: там было бы чёрное
        None => {
            let (w, h) = (screen.w as u16, screen.h as u16);
            let got = x.get_image(ImageFormat::Z_PIXMAP, root, screen.x as i16, screen.y as i16, w, h, !0).ok()?;
            let got = got.reply().ok().filter(|r| r.data.len() == w as usize * h as usize * 4)?;
            let dots = got.data.as_chunks::<4>().0.iter().map(|c| [c[2], c[1], c[0]].map(|v| v as f32 / 255.0));
            Shot { name: String::new(), size: (w as usize, h as usize), dots: dots.collect() }
        }
    };
    let (w, h) = shot.size;
    let (kx, ky) = (w as f32 / screen.w as f32, h as f32 / screen.h as f32);
    let one = |i: usize| {
        let near = |v: i32, k: f32, most: usize| ((v as f32 + 0.5) * k).clamp(0.0, most as f32 - 1.0) as usize;
        let px = near(at.0 - screen.x + (i % size.0) as i32, kx, w);
        shot.dots[near(at.1 - screen.y + (i / size.0) as i32, ky, h) * w + px]
    };
    Some((0..size.0 * size.1).map(one).collect())
}

/// Снимок экрана под Wayland отдаёт только сам рабочий стол. KDE делает это молча для программ, у которых так записано
/// в ярлыке, см. desk::entry.
// ponytail: в GNOME и других под стеклом спокойный фон; там снимок возможен лишь через портал, а он каждый раз мигает.
fn shot() -> Option<Shot> {
    if !wayland() || !env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE")) {
        return None;
    }
    let since = Instant::now();
    let limit = Duration::from_millis(700);
    match desk::wait(async { tokio::time::timeout(limit, kwin()).await }) {
        Ok(Ok(shot)) => {
            log(format!("Снимок экрана {}: {} мс", shot.name, since.elapsed().as_millis()));
            Some(shot)
        }
        Ok(Err(e)) => {
            log(format!("Снимок экрана: {e}"));
            None
        }
        Err(_) => {
            log("Снимок экрана: KDE не ответила".into());
            None
        }
    }
}

async fn kwin() -> Any<Shot> {
    use std::collections::HashMap;
    let (mut from, to) = std::io::pipe()?;
    let read = thread::spawn(move || {
        let mut all = vec![];
        from.read_to_end(&mut all).map(|_| all)
    });
    let bus = zbus::Connection::session().await?;
    let options = HashMap::from([("native-resolution", Variant::from(true))]);
    let service = "org.kde.KWin.ScreenShot2";
    let answer = {
        let body = (options, zbus::Fd::from(&to));
        bus.call_method(Some(service), "/org/kde/KWin/ScreenShot2", Some(service), "CaptureActiveScreen", &body).await
    };
    drop(to); // иначе конца картинки не дождёмся
    let answer = answer?;
    let mut about: HashMap<String, OwnedVariant> = answer.body().deserialize()?;
    let mut number = |name: &str| -> Any<usize> {
        let value = about.remove(name).ok_or_else(|| format!("нет поля {name}"))?;
        Ok(u32::try_from(&value).or_else(|_| i32::try_from(&value).map(|v| v as u32))? as usize)
    };
    let (w, h, stride, format) = (number("width")?, number("height")?, number("stride")?, number("format")?);
    let name = about.remove("screen").and_then(|v| String::try_from(v).ok()).unwrap_or_default();
    let data = read.join().map_err(|_| "чтение снимка оборвалось")??;
    // Номера из QImage::Format: 4–6 — BGRA, 16–18 — RGBA.
    let order = match format {
        4..=6 => [2, 1, 0],
        16..=18 => [0, 1, 2],
        _ => return Err(format!("незнакомый вид картинки {format}").into()),
    };
    if w == 0 || h == 0 || stride < w * 4 || data.len() < stride * h {
        return Err("снимок неполный".into());
    }
    let dot = |i: usize| order.map(|c| data[i / w * stride + i % w * 4 + c] as f32 / 255.0);
    Ok(Shot { name, size: (w, h), dots: (0..w * h).map(dot).collect() })
}
