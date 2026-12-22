#![windows_subsystem = "windows"]
//! Окно программы: чистый Win32 и GDI, без фреймворков, чтобы exe был маленьким.
mod bar;
mod engine;
mod lang;

use engine::{Event, Info, Request, Task};
use std::{
    ffi::c_void,
    fs,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::{DwmFlush, DwmSetWindowAttribute}, Gdi::*},
    System::{Com::*, DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*},
    UI::{
        Controls::*,
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

const W: i32 = 480;
const H: i32 = 392;
const PAD: i32 = 24;
const RIGHT: i32 = W - PAD;
const LABELS: i32 = 104; // где начинаются переключатели
const FIELD: i32 = RIGHT - 184; // правый край поля ссылки
const WM_WORKER: u32 = WM_APP + 1;
const WM_FRAME: u32 = WM_APP + 2;
const TIMER_LINK: usize = 1;

const BLACK: u32 = 0x000000;
const WHITE: u32 = 0xFFFFFF;
const LINE: u32 = 0x4A4A4A;
const HOVER: u32 = 0x242424;
const MUTED: u32 = 0xA0A0A0;
const OFF: u32 = 0x6A6A6A;

const START: u32 = DT_SINGLELINE | DT_VCENTER;
const MID: u32 = START | DT_CENTER;

const VIDEO: [&str; 3] = ["mp4", "mkv", "webm"];
const AUDIO: [&str; 4] = ["mp3", "m4a", "opus", "wav"];
const HEIGHTS: [(u32, &str); 5] = [(480, "480p"), (720, "720p"), (1080, "1080p"), (1440, "2K"), (2160, "4K")];
const BITRATES: [(u32, &str); 3] = [(128, "128"), (192, "192"), (320, "320")];

/// Сообщения рабочих потоков окну; номер работы отсекает устаревшие.
enum Msg {
    Status(String),
    Progress(f32),
    Found(Result<Info, String>),
    Done(Result<PathBuf, String>),
}
static INBOX: Mutex<Vec<(u64, Msg)>> = Mutex::new(vec![]);
/// Сколько рабочих потоков ещё не закончили и не убрали за собой.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

fn work(hwnd: HWND, task: Arc<Task>, job: impl FnOnce(&Task, &dyn Fn(Event)) -> Msg + Send + 'static) {
    ACTIVE.fetch_add(1, SeqCst);
    std::thread::spawn(move || {
        let send = |m| {
            INBOX.lock().unwrap().push((task.id, m));
            unsafe { PostMessageW(hwnd, WM_WORKER, 0, 0) };
        };
        let last = job(&task, &|e| send(match e {
            Event::Status(s) => Msg::Status(s),
            Event::Progress(p) => Msg::Progress(p),
        }));
        send(last);
        ACTIVE.fetch_sub(1, SeqCst);
    });
}

/// Полоса сейчас движется.
static MOVING: AtomicBool = AtomicBool::new(false);
/// Окно ещё не нарисовало прошлый кадр.
static FRAME: AtomicBool = AtomicBool::new(false);

/// Шлёт окну кадры в такт экрану, пока полоса движется.
fn animate(hwnd: HWND) {
    if MOVING.swap(true, SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        while MOVING.load(SeqCst) {
            let t = Instant::now();
            unsafe {
                if IsIconic(hwnd) != 0 {
                    std::thread::sleep(Duration::from_millis(200));
                } else if DwmFlush() != 0 || t.elapsed() < Duration::from_millis(3) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                if !FRAME.swap(true, SeqCst) {
                    PostMessageW(hwnd, WM_FRAME, 0, 0);
                }
            }
        }
    });
}

/// Поиск по вставленной ссылке.
struct Lookup {
    url: String,
    task: Arc<Task>,
    started: Instant,
    /// None, пока ищем
    found: Option<Arc<Info>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Paste,
    Clear,
    Audio(bool),
    Height(u32),
    Format(usize),
    Bitrate(u32),
    Folder,
    Open,
    Go,
    Cancel,
    Language,
}

struct Item {
    act: Act,
    label: String,
    rc: RECT,
    selected: bool,
    enabled: bool,
}

struct App {
    hwnd: HWND,
    edit: HWND,
    dpi: i32,
    font: HFONT,
    small: HFONT,
    bold: HFONT,
    black: HBRUSH,
    audio: bool,
    height: u32,
    video_fmt: usize,
    audio_fmt: usize,
    bitrate: u32,
    folder: PathBuf,
    data: PathBuf,
    /// язык выбран кнопкой, а не взят из Windows
    own_language: bool,
    /// нажато «Скачать», работа ещё идёт
    busy: bool,
    lookup: Option<Lookup>,
    download: Option<Arc<Task>>,
    bar: bar::Bar,
    /// когда нарисован прошлый кадр полосы
    frame: Instant,
    /// файл готов, полоса доезжает до конца
    ready: Option<PathBuf>,
    status: String,
    last: Option<PathBuf>,
    hover: Option<Act>,
    focus: Option<Act>,
}

fn describe(info: &Info) -> String {
    let (title, n) = (&info.title, &info.length);
    match (n.as_str(), &info.json) {
        ("", _) => tr!("Нашёл: {title}", "Found: {title}"),
        (_, Some(_)) => tr!("Нашёл: {title} ({n})", "Found: {title} ({n})"),
        (_, None) => tr!("Плейлист: {title}, роликов: {n}", "Playlist: {title}, videos: {n}"),
    }
}

fn hint() -> String {
    tr!("Вставь ссылку и нажми «Скачать»", "Paste a link and press Download").into()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

impl App {
    fn px(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
    }

    fn scaled(&self, r: RECT) -> RECT {
        rect(self.px(r.left), self.px(r.top), self.px(r.right), self.px(r.bottom))
    }

    /// Все кликабельные элементы в порядке обхода клавишей Tab.
    fn items(&self) -> Vec<Item> {
        let mut v = vec![];
        let free = !self.busy;
        let mut add = |act, label: &str, rc, selected, enabled| {
            v.push(Item { act, label: label.to_string(), rc: self.scaled(rc), selected, enabled })
        };
        add(Act::Paste, &tr!("Вставить", "Paste"), rect(FIELD, 24, FIELD + 92, 68), false, free);
        let filled = unsafe { GetWindowTextLengthW(self.edit) } > 0;
        add(Act::Clear, &tr!("Очистить", "Clear"), rect(FIELD + 92, 24, RIGHT, 68), false, free && filled);
        let mid = W / 2;
        add(Act::Audio(false), &tr!("Видео", "Video"), rect(PAD, 84, mid, 120), !self.audio, free);
        add(Act::Audio(true), &tr!("Музыка", "Music"), rect(mid, 84, RIGHT, 120), self.audio, free);
        let cell = |i: usize, n: usize| {
            let w = RIGHT - LABELS;
            (LABELS + w * i as i32 / n as i32, LABELS + w * (i as i32 + 1) / n as i32)
        };
        let formats: &[&str] = if self.audio { &AUDIO } else { &VIDEO };
        let chosen = if self.audio { self.audio_fmt } else { self.video_fmt };
        for (i, f) in formats.iter().enumerate() {
            let (l, r) = cell(i, formats.len());
            add(Act::Format(i), &f.to_uppercase(), rect(l, 136, r, 168), i == chosen, free);
        }
        if !self.audio {
            for (i, (h, t)) in HEIGHTS.iter().enumerate() {
                let (l, r) = cell(i, HEIGHTS.len());
                add(Act::Height(*h), t, rect(l, 180, r, 212), *h == self.height, free);
            }
        } else if self.audio_fmt == 0 {
            for (i, (b, t)) in BITRATES.iter().enumerate() {
                let (l, r) = cell(i, BITRATES.len());
                add(Act::Bitrate(*b), t, rect(l, 180, r, 212), *b == self.bitrate, free);
            }
        }
        add(Act::Folder, &tr!("Изменить", "Change"), rect(RIGHT - 176, 224, RIGHT - 88, 256), false, free);
        add(Act::Open, &tr!("Открыть", "Open"), rect(RIGHT - 80, 224, RIGHT, 256), false, true);
        if self.busy {
            add(Act::Cancel, &tr!("Отмена", "Cancel"), rect(RIGHT - 96, 276, RIGHT, 324), false, true);
        } else {
            add(Act::Go, &tr!("Скачать", "Download"), rect(PAD, 276, RIGHT, 324), true, true);
        }
        // надпись называет язык, на который переключит кнопка
        let other = if lang::english() { "RU" } else { "EN" };
        add(Act::Language, other, rect(RIGHT - 40, 340, RIGHT, 368), false, free);
        v
    }

    fn redraw(&self) {
        unsafe { InvalidateRect(self.hwnd, null(), 0) };
    }

    fn set_placeholder(&self) {
        let text = wide(&tr!("Ссылка на видео или музыку", "Link to a video or music"));
        unsafe { SendMessageW(self.edit, EM_SETCUEBANNER, 1, text.as_ptr() as isize) };
    }

    fn make_fonts(&mut self) {
        let make = |size: i32, weight: i32| unsafe {
            CreateFontW(-self.px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide("Segoe UI").as_ptr())
        };
        let fonts = (make(14, 400), make(13, 400), make(16, 600));
        unsafe {
            for f in [self.font, self.small, self.bold] {
                DeleteObject(f);
            }
        }
        (self.font, self.small, self.bold) = fonts;
        let r = self.scaled(rect(PAD + 12, 36, FIELD - 12, 57));
        unsafe {
            SendMessageW(self.edit, WM_SETFONT, self.font as usize, 1);
            MoveWindow(self.edit, r.left, r.top, r.right - r.left, r.bottom - r.top, 1);
        }
    }

    fn text(&self, dc: HDC, s: &str, r: RECT, font: HFONT, color: u32, flags: u32) {
        let mut r = r;
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            SelectObject(dc, font);
            SetTextColor(dc, color);
            DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut r, flags | DT_NOPREFIX);
        }
    }

    fn fill(&self, dc: HDC, r: RECT, color: u32) {
        unsafe {
            let b = CreateSolidBrush(color);
            FillRect(dc, &r, b);
            DeleteObject(b);
        }
    }

    fn frame(&self, dc: HDC, r: RECT, color: u32, width: i32) {
        let t = self.px(width).max(1);
        self.fill(dc, rect(r.left, r.top, r.right, r.top + t), color);
        self.fill(dc, rect(r.left, r.bottom - t, r.right, r.bottom), color);
        self.fill(dc, rect(r.left, r.top, r.left + t, r.bottom), color);
        self.fill(dc, rect(r.right - t, r.top, r.right, r.bottom), color);
    }

    /// `all` — рисовать всё окно, иначе только полосу загрузки.
    fn paint(&self, dc: HDC, all: bool) {
        unsafe { SetBkMode(dc, TRANSPARENT as i32) };
        self.fill(dc, self.scaled(rect(0, 0, W, H)), BLACK);
        if all {
            self.paint_settings(dc);
        }
        self.paint_bar(dc);
        for it in self.items() {
            if !all && it.act != Act::Go && it.act != Act::Cancel {
                continue;
            }
            self.paint_item(dc, &it);
        }
        if all {
            let r = self.scaled(rect(PAD, 336, RIGHT - 52, 378));
            self.text(dc, &self.status, r, self.small, MUTED, DT_WORDBREAK | DT_END_ELLIPSIS | DT_EDITCONTROL);
        }
    }

    fn paint_settings(&self, dc: HDC) {
        let editing = unsafe { GetFocus() } == self.edit;
        self.frame(dc, self.scaled(rect(PAD, 24, FIELD, 68)), if editing { WHITE } else { LINE }, 1);

        let label = |s: &str, y: i32| self.text(dc, s, self.scaled(rect(PAD, y, LABELS, y + 32)), self.font, MUTED, START);
        label(&tr!("Формат", "Format"), 136);
        label(&if self.audio { tr!("Битрейт", "Bitrate") } else { tr!("Качество", "Quality") }, 180);
        label(&tr!("Папка", "Folder"), 224);
        if self.audio && self.audio_fmt != 0 {
            let s = if AUDIO[self.audio_fmt] == "wav" { tr!("Без сжатия", "Uncompressed") } else { tr!("Максимальный из доступных", "Best available") };
            self.text(dc, &s, self.scaled(rect(LABELS, 180, RIGHT, 212)), self.font, WHITE, START);
        }
        let name = self.folder.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.folder.to_string_lossy().into_owned());
        self.text(dc, &name, self.scaled(rect(LABELS, 224, RIGHT - 188, 256)), self.font, WHITE, START | DT_END_ELLIPSIS);
    }

    fn paint_bar(&self, dc: HDC) {
        let morph = self.bar.morph();
        if self.bar.visible() {
            let (w, h, dots) = self.bar.draw(self.dpi as f32 / 96.0);
            let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            (info.bmiHeader.biWidth, info.bmiHeader.biHeight) = (w, -h); // строки сверху вниз
            (info.bmiHeader.biPlanes, info.bmiHeader.biBitCount) = (1, 32);
            unsafe {
                SetDIBitsToDevice(dc, self.px(bar::LEFT), self.px(bar::TOP), w as u32, h as u32, 0, 0, 0, h as u32, dots.as_ptr() as _, &info, DIB_RGB_COLORS);
            }
            let light = ((morph - 0.7) / 0.3).clamp(0.0, 1.0);
            if light > 0.0 {
                let color = (light * 255.0) as u32 * 0x010101;
                self.text(dc, &format!("{}%", self.bar.percent()), self.scaled(rect(PAD, 284, PAD + 56, 324)), self.bold, color, START);
            }
        }
    }

    fn paint_item(&self, dc: HDC, it: &Item) {
        if it.act == Act::Go && self.bar.visible() {
            // линия разворачивается обратно в кнопку, надпись проступает в конце
            let color = ((self.bar.morph() * 2.5).min(1.0) * 255.0) as u32 * 0x010101;
            if color != WHITE {
                self.text(dc, &it.label, it.rc, self.bold, color, MID);
            }
            return;
        }
        let hot = it.enabled && self.hover == Some(it.act);
        let (bg, fg) = match (it.selected, it.enabled) {
            (true, true) => (if hot { 0xDCDCDC } else { WHITE }, BLACK),
            (true, false) => (OFF, BLACK),
            (false, true) => (if hot { HOVER } else { BLACK }, WHITE),
            (false, false) => (BLACK, OFF),
        };
        self.fill(dc, it.rc, bg);
        if !it.selected {
            self.frame(dc, it.rc, LINE, 1);
        }
        let font = if matches!(it.act, Act::Go | Act::Cancel) { self.bold } else { self.font };
        self.text(dc, &it.label, it.rc, font, fg, MID);
        if self.focus == Some(it.act) {
            let g = self.px(3);
            let r = rect(it.rc.left + g, it.rc.top + g, it.rc.right - g, it.rc.bottom - g);
            self.frame(dc, r, if it.selected { BLACK } else { WHITE }, 2);
        }
    }

    /// Следующий кадр полосы.
    fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.frame).as_secs_f32().min(0.25);
        self.frame = now;
        self.bar.step(dt, self.busy, self.ready.is_some());
        if self.bar.arrived() {
            if let Some(f) = self.ready.take() {
                self.finish(Ok(f));
                self.redraw();
            }
        }
        if !self.busy && !self.bar.visible() {
            MOVING.store(false, SeqCst);
        }
        unsafe {
            InvalidateRect(self.hwnd, &self.scaled(rect(PAD, bar::TOP, RIGHT, bar::BOTTOM)), 0);
            UpdateWindow(self.hwnd);
        }
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Paste => {
                if let Some(t) = clipboard(self.hwnd) {
                    unsafe { SetWindowTextW(self.edit, wide(t.trim()).as_ptr()) };
                }
            }
            Act::Clear => unsafe {
                SetWindowTextW(self.edit, wide("").as_ptr());
                SetFocus(self.edit);
            },
            Act::Language => {
                lang::set_english(!lang::english());
                self.own_language = true;
                self.set_placeholder();
                self.status = match self.lookup.as_ref().and_then(|l| l.found.as_ref()) {
                    Some(info) => describe(info),
                    None => hint(),
                };
            }
            Act::Audio(x) => self.audio = x,
            Act::Height(h) => self.height = h,
            Act::Format(i) if self.audio => self.audio_fmt = i,
            Act::Format(i) => self.video_fmt = i,
            Act::Bitrate(b) => self.bitrate = b,
            Act::Folder => {
                if let Some(p) = pick_folder(self.hwnd) {
                    self.folder = p;
                    self.last = None;
                }
            }
            Act::Open => {
                let mut c = Command::new("explorer.exe");
                match self.last.as_ref().filter(|f| f.exists()) {
                    Some(f) => c.raw_arg(format!("/select,\"{}\"", f.display())),
                    None => c.arg(&self.folder),
                };
                let _ = c.spawn();
            }
            Act::Go => self.start(),
            Act::Cancel if self.ready.is_some() => {
                // отменять уже нечего: файл готов
                let f = self.ready.take().unwrap();
                self.finish(Ok(f));
            }
            Act::Cancel => {
                self.status = tr!("Отменяю", "Cancelling").into();
                match &self.download {
                    Some(t) => t.cancel(),
                    None => self.finish(Err(tr!("Отменено", "Cancelled").into())),
                }
            }
        }
        self.save();
        self.redraw();
    }

    /// Ссылка из поля. Ok(None) — поле пустое.
    fn url(&self) -> Result<Option<String>, String> {
        let mut buf = [0u16; 4096];
        let n = unsafe { GetWindowTextW(self.edit, buf.as_mut_ptr(), buf.len() as i32) };
        let mut url = String::from_utf16_lossy(&buf[..n as usize]).trim().to_string();
        if url.is_empty() {
            return Ok(None);
        }
        if !url.contains("://") {
            url.insert_str(0, "https://");
        }
        let web = url.starts_with("https://") || url.starts_with("http://");
        if !web || url.contains(char::is_whitespace) || !url.contains('.') {
            return Err(tr!("Это не похоже на ссылку", "This does not look like a link").into());
        }
        Ok(Some(url))
    }

    /// Начинает искать ролик, не дожидаясь кнопки «Скачать».
    fn find(&mut self, url: String) {
        // адреса файлов со временем протухают, поэтому старый результат не годится
        if self.lookup.as_ref().is_some_and(|l| l.url == url && l.started.elapsed() < Duration::from_secs(3600)) {
            return;
        }
        self.drop_lookup();
        let task = Arc::new(Task::new());
        self.bar.target = 0.0;
        self.status = tr!("Ищу ролик", "Looking up the link").into();
        let (data, link) = (self.data.clone(), url.clone());
        work(self.hwnd, task.clone(), move |t, ev| Msg::Found(engine::lookup(t, &link, &data, ev)));
        self.lookup = Some(Lookup { url, task, started: Instant::now(), found: None });
    }

    fn drop_lookup(&mut self) {
        if let Some(l) = self.lookup.take() {
            l.task.cancel();
        }
    }

    /// Текст в поле изменился и пользователь перестал печатать.
    fn link_changed(&mut self) {
        if self.busy {
            return;
        }
        match self.url() {
            Ok(Some(u)) => self.find(u),
            other => {
                self.drop_lookup();
                self.status = other.err().unwrap_or_else(hint);
            }
        }
        self.redraw();
    }

    fn start(&mut self) {
        if self.busy {
            return;
        }
        let url = match self.url() {
            Ok(Some(u)) => u,
            Ok(None) => return self.status = tr!("Сначала вставь ссылку", "Paste a link first").into(),
            Err(e) => return self.status = e,
        };
        self.busy = true;
        self.focus = None;
        self.bar.reset();
        let mut on = 1i32;
        unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut _ as _, 0) };
        self.bar.calm = on == 0;
        self.frame = Instant::now();
        animate(self.hwnd);
        unsafe { SendMessageW(self.edit, EM_SETREADONLY, 1, 0) };
        self.find(url);
        self.begin();
    }

    /// Запускает загрузку, если ролик уже найден; иначе её запустит on_worker.
    fn begin(&mut self) {
        let Some(Lookup { url, found: Some(info), .. }) = &self.lookup else { return };
        let req = Request {
            url: url.clone(),
            audio: self.audio,
            height: self.height,
            format: if self.audio { AUDIO[self.audio_fmt] } else { VIDEO[self.video_fmt] },
            bitrate: self.bitrate,
            folder: self.folder.clone(),
        };
        let (info, data, task) = (info.clone(), self.data.clone(), Arc::new(Task::new()));
        self.bar.target = 0.0;
        self.status = tr!("Начинаю загрузку", "Starting the download").into();
        self.download = Some(task.clone());
        work(self.hwnd, task, move |t, ev| Msg::Done(engine::download(t, &req, &info, &data, ev)));
    }

    fn finish(&mut self, r: Result<PathBuf, String>) {
        if self.download.take().is_none() {
            self.drop_lookup(); // искали, но не нашли или передумали
        }
        self.busy = false;
        self.status = match r {
            Ok(f) => {
                let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.last = Some(f);
                tr!("Готово: {name}", "Done: {name}")
            }
            Err(e) => e,
        };
        unsafe {
            SendMessageW(self.edit, EM_SETREADONLY, 0, 0);
            if GetForegroundWindow() != self.hwnd {
                FlashWindow(self.hwnd, 1);
            }
        }
    }

    fn on_worker(&mut self) {
        let inbox = std::mem::take(&mut *INBOX.lock().unwrap());
        for (id, m) in inbox {
            let current = match &self.download {
                Some(t) => t.id == id,
                None => self.lookup.as_ref().is_some_and(|l| l.task.id == id),
            };
            if !current {
                continue;
            }
            match m {
                Msg::Status(s) => self.status = s,
                Msg::Progress(p) => self.bar.target = p,
                Msg::Found(Ok(info)) => {
                    self.status = describe(&info);
                    if let Some(l) = &mut self.lookup {
                        l.found = Some(Arc::new(info));
                    }
                    if self.busy {
                        self.begin();
                    }
                }
                Msg::Found(Err(e)) if self.busy => self.finish(Err(e)),
                Msg::Found(Err(e)) => {
                    self.drop_lookup();
                    self.status = e;
                }
                Msg::Done(Ok(f)) => {
                    self.bar.target = 1.0;
                    self.ready = Some(f);
                }
                Msg::Done(r) => self.finish(r),
            }
        }
        self.redraw();
    }

    fn hit(&self, lp: LPARAM) -> Option<Act> {
        let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
        self.items().into_iter()
            .find(|i| i.enabled && x >= i.rc.left && x < i.rc.right && y >= i.rc.top && y < i.rc.bottom)
            .map(|i| i.act)
    }

    /// Возвращает true, если клавиша обработана.
    fn key(&mut self, vk: u16) -> bool {
        match vk {
            VK_TAB => {
                // None — поле ссылки, дальше по кругу все доступные кнопки
                let mut order = vec![None];
                order.extend(self.items().into_iter().filter(|i| i.enabled).map(|i| Some(i.act)));
                let at = order.iter().position(|x| *x == self.focus).unwrap_or(0);
                let step = if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 { order.len() - 1 } else { 1 };
                self.focus = order[(at + step) % order.len()];
                unsafe { SetFocus(if self.focus.is_some() { self.hwnd } else { self.edit }) };
                self.redraw();
                true
            }
            VK_RETURN => {
                self.act(self.focus.unwrap_or(Act::Go));
                true
            }
            VK_SPACE if self.focus.is_some() => {
                self.act(self.focus.unwrap());
                true
            }
            _ => false,
        }
    }

    fn save(&self) {
        let mut s = format!(
            "audio={}\nheight={}\nvideo={}\nsound={}\nbitrate={}\nfolder={}\n",
            self.audio as u8, self.height, VIDEO[self.video_fmt], AUDIO[self.audio_fmt], self.bitrate, self.folder.display()
        );
        if self.own_language {
            s += if lang::english() { "lang=en\n" } else { "lang=ru\n" };
        }
        let _ = fs::write(self.data.join("settings.txt"), s);
    }

    fn load(&mut self) {
        let s = fs::read_to_string(self.data.join("settings.txt")).unwrap_or_default();
        for (k, v) in s.lines().filter_map(|l| l.split_once('=')) {
            let n = v.parse::<u32>().unwrap_or(0);
            match k {
                "audio" => self.audio = n == 1,
                "lang" => {
                    self.own_language = true;
                    lang::set_english(v == "en");
                }
                "height" if HEIGHTS.iter().any(|h| h.0 == n) => self.height = n,
                "bitrate" if BITRATES.iter().any(|b| b.0 == n) => self.bitrate = n,
                "video" => self.video_fmt = VIDEO.iter().position(|f| *f == v).unwrap_or(0),
                "sound" => self.audio_fmt = AUDIO.iter().position(|f| *f == v).unwrap_or(0),
                // на другом компьютере папки может не быть, тогда остаются «Загрузки»
                "folder" if PathBuf::from(v).is_dir() => self.folder = v.into(),
                _ => {}
            }
        }
    }
}

unsafe fn from_ptr(p: *const u16) -> String {
    let n = (0..).take_while(|i| *p.add(*i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

fn clipboard(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let h = GetClipboardData(13); // CF_UNICODETEXT
        let p = if h != 0 { GlobalLock(h as *mut c_void) as *const u16 } else { null() };
        let s = (!p.is_null()).then(|| from_ptr(p));
        if !p.is_null() {
            GlobalUnlock(h as *mut c_void);
        }
        CloseClipboard();
        s
    }
}

fn downloads() -> PathBuf {
    unsafe {
        let mut p = null_mut();
        let found = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, 0, &mut p) == 0;
        let path = if found { from_ptr(p) } else { "C:\\".into() };
        CoTaskMemFree(p as *const c_void);
        path.into()
    }
}

/// Системный диалог выбора папки (IFileOpenDialog). В windows-sys нет
/// COM-интерфейсов, поэтому методы вызываются по номеру в таблице.
fn pick_folder(owner: HWND) -> Option<PathBuf> {
    type Obj = *mut c_void;
    unsafe fn method<F: Copy>(o: Obj, index: usize) -> F {
        std::mem::transmute_copy(&*(*(o as *const *const usize)).add(index))
    }
    const CLSID: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
    const IID: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
    type Release = unsafe extern "system" fn(Obj) -> u32;
    unsafe {
        let mut dlg: Obj = null_mut();
        if CoCreateInstance(&CLSID, null_mut(), CLSCTX_INPROC_SERVER, &IID, &mut dlg) < 0 {
            return None;
        }
        // SetOptions: FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM
        method::<unsafe extern "system" fn(Obj, u32) -> i32>(dlg, 9)(dlg, 0x60);
        let title = wide(&tr!("Куда сохранять файлы", "Where to save files"));
        method::<unsafe extern "system" fn(Obj, *const u16) -> i32>(dlg, 17)(dlg, title.as_ptr());
        let mut path = None;
        if method::<unsafe extern "system" fn(Obj, HWND) -> i32>(dlg, 3)(dlg, owner) >= 0 {
            let mut item: Obj = null_mut();
            if method::<unsafe extern "system" fn(Obj, *mut Obj) -> i32>(dlg, 20)(dlg, &mut item) >= 0 {
                let mut name: *mut u16 = null_mut();
                // GetDisplayName(SIGDN_FILESYSPATH)
                if method::<unsafe extern "system" fn(Obj, u32, *mut *mut u16) -> i32>(item, 5)(item, 0x8005_8000, &mut name) >= 0 {
                    path = Some(from_ptr(name).into());
                    CoTaskMemFree(name as *const c_void);
                }
                method::<Release>(item, 2)(item);
            }
        }
        method::<Release>(dlg, 2)(dlg);
        path
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_PAINT => {
            let mut ps = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let (w, h) = ((*app).px(W), (*app).px(H));
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, w, h);
            let old = SelectObject(mem, bmp);
            let r = ps.rcPaint;
            let all = r.top < (*app).px(bar::TOP) || r.bottom > (*app).px(bar::BOTTOM);
            (*app).paint(mem, all);
            BitBlt(dc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            SetTextColor(wp as HDC, if (*app).busy { MUTED } else { WHITE });
            SetBkColor(wp as HDC, BLACK);
            (*app).black
        }
        WM_COMMAND => {
            let code = (wp >> 16) as u32;
            if code == EN_CHANGE {
                SetTimer(hwnd, TIMER_LINK, 250, None);
                (*app).redraw();
            }
            if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                if code == EN_SETFOCUS {
                    (*app).focus = None;
                }
                (*app).redraw();
            }
            0
        }
        WM_MOUSEMOVE => {
            let h = (*app).hit(lp);
            if h != (*app).hover {
                (*app).hover = h;
                (*app).redraw();
            }
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut t);
            0
        }
        WM_MOUSELEAVE => {
            (*app).hover = None;
            (*app).redraw();
            0
        }
        WM_LBUTTONDOWN => {
            if let Some(a) = (*app).hit(lp) {
                (*app).focus = None;
                (*app).act(a);
            }
            0
        }
        WM_TIMER => {
            KillTimer(hwnd, TIMER_LINK);
            (*app).link_changed();
            0
        }
        WM_FRAME => {
            FRAME.store(false, SeqCst);
            (*app).tick();
            0
        }
        WM_WORKER => {
            (*app).on_worker();
            0
        }
        WM_DPICHANGED => {
            (*app).dpi = (wp & 0xFFFF) as i32;
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, 0, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            (*app).make_fonts();
            (*app).redraw();
            0
        }
        WM_ACTIVATE => {
            if wp & 0xFFFF != 0 && (*app).focus.is_none() {
                SetFocus((*app).edit);
            }
            0
        }
        WM_DESTROY => {
            (*app).drop_lookup();
            if let Some(t) = &(*app).download {
                t.cancel();
            }
            // даём рабочим потокам удалить временные файлы
            for _ in 0..50 {
                if ACTIVE.load(SeqCst) == 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            // подмена exe должна закончиться до выхода, а новая — не начаться
            std::mem::forget(engine::SWAP.lock());
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    lang::use_system();
    let data = engine::data_dir();
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let inst = GetModuleHandleW(null());
        let class = wide("SkachokWindow");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        wc.hIcon = LoadIconW(inst, 1 as *const u16);
        wc.hCursor = LoadCursorW(0, IDC_ARROW);
        RegisterClassW(&wc);

        let dpi = GetDpiForSystem() as i32;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let mut r = rect(0, 0, (W * dpi + 48) / 96, (H * dpi + 48) / 96);
        AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi as u32);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let x = (GetSystemMetrics(SM_CXSCREEN) - w) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - h) / 2;
        let hwnd = CreateWindowExW(0, class.as_ptr(), wide("Skachok").as_ptr(), style, x, y, w, h, 0, 0, inst, null());
        let (dark, caption) = (1i32, BLACK);
        DwmSetWindowAttribute(hwnd, 20, &dark as *const _ as _, 4); // тёмный заголовок
        DwmSetWindowAttribute(hwnd, 35, &caption as *const _ as _, 4); // чёрный, Windows 11
        let edit = CreateWindowExW(0, wide("EDIT").as_ptr(), null(), WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32, 0, 0, 10, 10, hwnd, 0, inst, null());
        SendMessageW(edit, EM_SETLIMITTEXT, 4000, 0);

        let app = Box::leak(Box::new(App {
            hwnd, edit, dpi: GetDpiForWindow(hwnd) as i32, font: 0, small: 0, bold: 0,
            black: CreateSolidBrush(BLACK),
            audio: false, height: 1080, video_fmt: 0, audio_fmt: 0, bitrate: 192,
            folder: downloads(), data: data.clone(), own_language: false, busy: false,
            lookup: None, download: None, bar: bar::Bar::default(), frame: Instant::now(), ready: None,
            status: hint(),
            last: None, hover: None, focus: None,
        }));
        app.load();
        app.status = hint();
        app.set_placeholder();
        app.make_fonts();
        let app = app as *mut App;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        ShowWindow(hwnd, SW_SHOW);
        SetFocus(edit);
        std::thread::spawn(move || {
            if let Ok(exe) = std::env::current_exe() {
                engine::clean_update(&exe);
                if let Ok(Some(v)) = engine::self_update(engine::RELEASES, env!("CARGO_PKG_VERSION"), &exe) {
                    SetWindowTextW(hwnd, wide(&tr!("Skachok: перезапусти для версии {v}", "Skachok: restart to get version {v}")).as_ptr());
                }
            }
            // не отбираем сеть и диск у первого поиска
            std::thread::sleep(Duration::from_secs(15));
            engine::update(&data)
        });

        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, 0, 0, 0) > 0 {
            if m.message == WM_KEYDOWN && (m.hwnd == hwnd || m.hwnd == edit) && (*app).key(m.wParam as u16) {
                continue;
            }
            // Enter в однострочном поле иначе издаёт системный звук
            if m.message == WM_CHAR && (m.wParam == 13 || m.wParam == 9) {
                continue;
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}
