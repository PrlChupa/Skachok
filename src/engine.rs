//! Скачивание движка (yt-dlp, ffmpeg, QuickJS) и запуск yt-dlp.
use crate::tr;
use std::{
    env, fs,
    io::{BufRead, BufReader, Read},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{atomic::{AtomicBool, AtomicU64, Ordering::SeqCst}, Mutex, RwLock},
    time::{Duration, Instant, SystemTime},
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE},
    System::JobObjects::*,
};

const NO_WINDOW: u32 = 0x0800_0000;
const YTDLP: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const QJS: (&str, &str) = (
    "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-windows-x86_64.exe",
    "ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7",
);
const FFMPEG: (&str, &str) = (
    "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-win32-x64.gz",
    "8883a3dffbd0a16cf4ef95206ea05283f78908dbfb118f73c83f4951dcc06d77",
);

#[derive(Clone)]
pub struct Request {
    pub url: String,
    pub audio: bool,
    pub height: u32,
    pub format: &'static str,
    pub bitrate: u32,
    pub folder: PathBuf,
}

/// Что нашлось по ссылке. `json` передаётся загрузчику, чтобы не искать ролик второй раз.
pub struct Info {
    pub title: String,
    /// Длительность, а для плейлиста — число роликов.
    pub length: String,
    /// Для плейлиста json не сохраняется: ролики ищутся по ходу загрузки.
    pub json: Option<Vec<u8>>,
}

pub enum Event {
    Status(String),
    /// 0.0..=1.0
    Progress(f32),
}

/// Тестам нужны ещё и локальные файлы.
const PROTO: &str = if cfg!(test) { "=https,file" } else { "=https" };
/// Репозиторий указан номером, а не именем: номер не меняется при смене ника,
/// а освободившийся ник может занять кто угодно и подсунуть своё «обновление».
pub const LATEST: &str = "https://api.github.com/repositories/1506954998/releases/latest";

/// Папка данных рядом с exe; если туда нельзя писать — в профиле пользователя.
pub fn data_dir() -> PathBuf {
    let near = env::current_exe().ok().and_then(|p| Some(p.parent()?.join("SkachokData")));
    if let Some(d) = near {
        let probe = d.join(".probe");
        if fs::create_dir_all(&d).is_ok() && fs::write(&probe, b"").is_ok() {
            let _ = fs::remove_file(probe);
            return d;
        }
    }
    let d = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("SkachokData");
    let _ = fs::create_dir_all(&d);
    d
}

/// Движком пользуются на чтение, подменяют при обновлении на запись.
static ENGINE: RwLock<()> = RwLock::new(());
/// Первая установка идёт в один поток.
static INSTALL: Mutex<()> = Mutex::new(());

/// Одна фоновая работа. Все её процессы лежат в Job Object: отмена завершает
/// их разом, а если приложение упадёт, Windows закроет их сама.
pub struct Task {
    pub id: u64,
    job: isize,
    cancelled: AtomicBool,
}

impl Task {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let job = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as _, std::mem::size_of_val(&info) as u32);
            job
        };
        Task { id: NEXT.fetch_add(1, SeqCst), job, cancelled: AtomicBool::new(false) }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, SeqCst);
        unsafe { TerminateJobObject(self.job, 1) };
    }

    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(SeqCst) { Err(tr!("Отменено", "Cancelled").into()) } else { Ok(()) }
    }

    fn spawn(&self, cmd: &mut Command) -> Result<Child, String> {
        self.check()?;
        let child = cmd.stdin(Stdio::null()).creation_flags(NO_WINDOW).spawn().map_err(|e| tr!("Не запускается загрузчик: {e}", "Could not start the downloader: {e}"))?;
        unsafe { AssignProcessToJobObject(self.job, child.as_raw_handle() as isize) };
        if self.check().is_err() {
            unsafe { TerminateJobObject(self.job, 1) };
        }
        Ok(child)
    }

    /// Временная папка этой работы.
    fn temp(&self) -> PathBuf {
        env::temp_dir().join(format!("skachok-{}-{}", std::process::id(), self.id))
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.job) };
    }
}

fn system(exe: &str) -> PathBuf {
    PathBuf::from(env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join(exe)
}

fn remove_dir(d: &Path) {
    // завершённый процесс отпускает файлы не мгновенно
    for _ in 0..15 {
        if !d.exists() || fs::remove_dir_all(d).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn sha256(data: &[u8]) -> String {
    let mut h = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), data.len() as u32, h.as_mut_ptr(), 32) };
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Скачивает файл системным curl (есть в Windows 10 1803 и новее).
fn fetch(task: &Task, url: &str, to: &Path, size_mb: f32, name: &str, ev: &dyn Fn(Event)) -> Result<Vec<u8>, String> {
    let _ = fs::remove_file(to);
    let mut child = task.spawn(
        Command::new(system("curl.exe"))
            .args(["-q", "-fsSL", "--retry", "3", "--connect-timeout", "20", "--proto", PROTO, "--proto-redir", "=https", "-o"])
            .arg(to).arg(url).stdout(Stdio::null()).stderr(Stdio::null()),
    )?;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        let mb = fs::metadata(to).map(|m| m.len()).unwrap_or(0) as f32 / 1048576.0;
        ev(Event::Status(tr!("Первый запуск: загружаю {name}, {mb:.0} из {size_mb:.0} МБ", "First run: downloading {name}, {mb:.0} of {size_mb:.0} MB")));
        ev(Event::Progress((mb / size_mb).min(1.0)));
        std::thread::sleep(Duration::from_millis(150));
    };
    if let Err(e) = task.check() {
        let _ = fs::remove_file(to);
        return Err(e);
    }
    if !status.success() {
        let _ = fs::remove_file(to);
        return Err(tr!("Не удалось загрузить {name}. Проверь интернет", "Could not download {name}. Check your internet connection"));
    }
    fs::read(to).map_err(|e| e.to_string())
}

/// Скачивает файл и сверяет контрольную сумму.
fn fetch_checked(task: &Task, url: &str, hash: &str, part: &Path, size_mb: f32, name: &str, ev: &dyn Fn(Event)) -> Result<Vec<u8>, String> {
    let data = fetch(task, url, part, size_mb, name, ev)?;
    if sha256(&data) != hash {
        let _ = fs::remove_file(part);
        return Err(tr!("Файл {name} повреждён при загрузке. Попробуй ещё раз", "{name} was damaged while downloading. Try again"));
    }
    Ok(data)
}

fn install(task: &Task, url: &str, hash: &str, dest: &Path, size_mb: f32, name: &str, ev: &dyn Fn(Event)) -> Result<(), String> {
    let part = dest.with_extension("part");
    let mut data = fetch_checked(task, url, hash, &part, size_mb, name, ev)?;
    if url.ends_with(".gz") {
        data = gunzip(&data).ok_or(tr!("Не удалось распаковать ffmpeg", "Could not unpack ffmpeg"))?;
    }
    fs::write(&part, data).and_then(|_| fs::rename(&part, dest)).map_err(|e| tr!("Не могу сохранить {name}: {e}", "Could not save {name}: {e}"))
}

/// Ставит свежий yt-dlp, если он отличается от установленного.
/// Берётся распакованная сборка: одиночный yt-dlp.exe при каждом запуске
/// секунду распаковывает себя во временную папку.
fn install_ytdlp(task: &Task, dir: &Path, ev: &dyn Fn(Event)) -> Result<(), String> {
    let sums = fetch(task, &format!("{YTDLP}SHA2-256SUMS"), &dir.join("sums.part"), 22.0, "yt-dlp", ev)?;
    let _ = fs::remove_file(dir.join("sums.part"));
    let sums = String::from_utf8_lossy(&sums).into_owned();
    let hash = sums.lines().find_map(|l| l.strip_suffix("  yt-dlp_win.zip")).ok_or(tr!("Не нашёл контрольную сумму yt-dlp", "Could not find the yt-dlp checksum"))?;
    let (live, new, mark) = (dir.join("yt-dlp"), dir.join("yt-dlp.new"), dir.join("yt-dlp.sha256"));
    if !live.join("yt-dlp.exe").exists() || fs::read_to_string(&mark).unwrap_or_default() != hash {
        let zip = dir.join("yt-dlp.part");
        fetch_checked(task, &format!("{YTDLP}yt-dlp_win.zip"), hash, &zip, 22.0, "yt-dlp", ev)?;
        remove_dir(&new);
        fs::create_dir_all(&new).map_err(|e| e.to_string())?;
        // tar есть в Windows 10 1803 и новее; относительный путь — чтобы не зависеть от букв в имени папки
        let ok = task.spawn(Command::new(system("tar.exe")).args(["-xf", "..\\yt-dlp.part"]).current_dir(&new).stdout(Stdio::null()).stderr(Stdio::null()))?
            .wait().is_ok_and(|s| s.success());
        let _ = fs::remove_file(&zip);
        task.check()?;
        if !ok || !new.join("yt-dlp.exe").exists() {
            return Err(tr!("Не удалось распаковать yt-dlp", "Could not unpack yt-dlp").into());
        }
        // ждём, пока движком никто не пользуется, и не мешаем новым загрузкам
        let _guard = loop {
            if let Ok(g) = ENGINE.try_write() {
                break g;
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        remove_dir(&live);
        fs::rename(&new, &live).and_then(|_| fs::write(&mark, hash)).map_err(|e| tr!("Не могу сохранить yt-dlp: {e}", "Could not save yt-dlp: {e}"))?;
        let _ = fs::remove_file(dir.join("yt-dlp.exe")); // осталось от версии 1.0
    }
    let _ = fs::write(dir.join("updated"), b"");
    Ok(())
}

fn gunzip(d: &[u8]) -> Option<Vec<u8>> {
    let flags = *d.get(3)?;
    let mut i = 10;
    if flags & 4 != 0 {
        i += 2 + u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]) as usize;
    }
    for bit in [8, 16] {
        if flags & bit != 0 {
            i += d.get(i..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        i += 2;
    }
    miniz_oxide::inflate::decompress_to_vec(d.get(i..)?).ok()
}

fn ensure(task: &Task, dir: &Path, ev: &dyn Fn(Event)) -> Result<(), String> {
    let _guard = INSTALL.lock();
    task.check()?;
    fs::create_dir_all(dir).map_err(|e| tr!("Не могу создать папку: {e}", "Could not create the folder: {e}"))?;
    let size = |file: &str, mb: f32| if dir.join(file).exists() { 0.0 } else { mb };
    let files = [(QJS, "qjs.exe", 1.5, "QuickJS"), (FFMPEG, "ffmpeg.exe", 28.0, "ffmpeg")];
    let first = size("yt-dlp/yt-dlp.exe", 22.0);
    let all = first + files.iter().map(|f| size(f.1, f.2)).sum::<f32>();
    // одна полоса на все компоненты, а не своя на каждый
    let share = |from: f32, mb: f32| move |e| ev(match e {
        Event::Progress(p) => Event::Progress((from + p * mb) / all),
        e => e,
    });
    if first > 0.0 {
        install_ytdlp(task, dir, &share(0.0, first))?;
    }
    let mut from = first;
    for ((url, hash), file, mb, name) in files {
        let dest = dir.join(file);
        if !dest.exists() {
            install(task, url, hash, &dest, mb, name, &share(from, mb))?;
            from += mb;
        }
    }
    Ok(())
}

/// Раз в сутки обновляет yt-dlp в фоне: YouTube часто меняется, старые версии ломаются.
pub fn update(data: &Path) {
    let dir = data.join("engine");
    let fresh = fs::metadata(dir.join("updated")).and_then(|m| m.modified()).ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|d| d < Duration::from_secs(86400));
    if !fresh && dir.join("yt-dlp/yt-dlp.exe").exists() {
        let _ = install_ytdlp(&Task::new(), &dir, &|_| ());
    }
}

/// Пока идёт подмена exe, выходить из программы нельзя.
pub static SWAP: Mutex<()> = Mutex::new(());

fn aside(exe: &Path, ext: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(ext);
    name.into()
}

/// Удаляет то, что осталось от прошлого обновления.
pub fn clean_update(exe: &Path) {
    let _ = fs::remove_file(aside(exe, ".old"));
    let _ = fs::remove_file(aside(exe, ".new"));
}

/// Адрес файла из ответа GitHub о релизе. Кавычки внутри текста релиза
/// экранированы, поэтому за ключ они не сойдут.
fn asset<'a>(release: &'a str, name: &str) -> Option<&'a str> {
    release.split("\"browser_download_url\"").skip(1)
        .filter_map(|s| s.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?.split('"').next())
        .find(|url| url.rsplit('/').next() == Some(name))
}

/// Обновляет саму программу. В каждом релизе лежит latest.txt: «версия sha256».
/// Запущенный exe нельзя перезаписать, но можно переименовать, поэтому новая
/// версия встаёт на его место и начинает работать при следующем запуске.
/// Возвращает установленную версию или None, если обновлять нечего.
pub fn self_update(latest: &str, current: &str, exe: &Path) -> Result<Option<String>, String> {
    let task = Task::new();
    let version = |v: &str| -> Option<Vec<u32>> {
        let n: Option<Vec<u32>> = v.split('.').map(|x| x.parse().ok()).collect();
        n.filter(|n| n.len() == 3)
    };
    let (new, old) = (aside(exe, ".new"), aside(exe, ".old"));
    let text = |url: &str| {
        let data = fetch(&task, url, &new, 1.0, "latest.txt", &|_| ());
        let _ = fs::remove_file(&new);
        data.map(|d| String::from_utf8_lossy(&d).into_owned())
    };
    let release = text(latest)?;
    let info = text(asset(&release, "latest.txt").ok_or("В релизе нет latest.txt")?)?;
    let (tag, hash) = info.trim().split_once(' ').ok_or("Неверный latest.txt")?;
    if version(tag).ok_or("Неверная версия")? <= version(current).unwrap_or_default() {
        return Ok(None);
    }
    let url = asset(&release, "Skachok.exe").ok_or("В релизе нет Skachok.exe")?;
    fetch_checked(&task, url, hash.trim(), &new, 1.0, "Skachok", &|_| ())?;
    let _guard = SWAP.lock();
    let fail = |e: std::io::Error| {
        let _ = fs::remove_file(&new);
        e.to_string()
    };
    if old.exists() {
        fs::remove_file(&old).map_err(fail)?;
    }
    fs::rename(exe, &old).map_err(fail)?;
    if let Err(e) = fs::rename(&new, exe) {
        let _ = fs::rename(&old, exe); // вернуть как было
        return Err(fail(e));
    }
    Ok(Some(tag.to_string()))
}

fn is_youtube(url: &str) -> bool {
    let host = url.split('/').nth(2).unwrap_or("").to_lowercase();
    ["youtube.com", "youtu.be"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// Команда yt-dlp с общими параметрами.
fn ytdlp(task: &Task, data: &Path) -> Command {
    let eng = data.join("engine");
    let temp = task.temp();
    let _ = fs::create_dir_all(&temp);
    let mut c = Command::new(eng.join("yt-dlp/yt-dlp.exe"));
    c.args(["--ignore-config", "--no-playlist", "--encoding", "utf-8", "--color", "never", "--js-runtimes"])
        .arg(format!("quickjs:{}", eng.join("qjs.exe").display()))
        .arg("--ffmpeg-location").arg(&eng).arg("--cache-dir").arg(data.join("cache"))
        .env("TMP", &temp).env("TEMP", &temp).env("PYTHONIOENCODING", "utf-8")
        .stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

/// dashy делит файл на куски, и их можно качать в несколько соединений.
fn youtube_args(hls: bool) -> [&'static str; 2] {
    ["--extractor-args", if hls { "youtube:formats=dashy" } else { "youtube:formats=dashy;skip=hls" }]
}

fn read_all(r: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let (mut r, mut b) = (r, vec![]);
        let _ = r.read_to_end(&mut b);
        b
    })
}

/// Узнаёт, что лежит по ссылке. Запускается сразу после вставки.
pub fn lookup(task: &Task, url: &str, data: &Path, ev: &dyn Fn(Event)) -> Result<Info, String> {
    ensure(task, &data.join("engine"), ev)?;
    ev(Event::Status(tr!("Ищу ролик", "Looking up the link").into()));
    ev(Event::Progress(0.0));
    let _guard = ENGINE.read();
    // Обычно YouTube отдаёт все качества и без решения JavaScript-задачи, а она
    // в QuickJS занимает 6 секунд. Полный способ (JS и HLS) остаётся запасным.
    let mut result = find(task, url, data, !is_youtube(url));
    if is_youtube(url) && result.is_err() && task.check().is_ok() {
        result = find(task, url, data, true);
    }
    remove_dir(&task.temp());
    task.check()?;
    result
}

fn find(task: &Task, url: &str, data: &Path, full: bool) -> Result<Info, String> {
    let mut cmd = ytdlp(task, data);
    if is_youtube(url) {
        cmd.args(youtube_args(full));
    }
    if !full {
        cmd.arg("--no-js-runtimes");
    }
    cmd.args(["-J", "--flat-playlist", "--print", "video:@V|%(title)s|%(duration_string|)s", "--print", "playlist:@L|%(title)s|%(playlist_count|)s", "--", url]);
    let mut child = task.spawn(&mut cmd)?;
    let errors = read_all(child.stderr.take().unwrap());
    let out = read_all(child.stdout.take().unwrap()).join().unwrap_or_default();
    let ok = child.wait().is_ok_and(|s| s.success());
    let errors = errors.join().unwrap_or_default();
    let (mut video, mut list, mut json) = (None, None, None);
    for line in out.split(|b| *b == b'\n') {
        if line.first() == Some(&b'{') {
            json = Some(line.to_vec());
            continue;
        }
        let line = String::from_utf8_lossy(line);
        let split = |t: &str| t.trim_end().rsplit_once('|').map(|(a, b)| (a.to_string(), b.to_string()));
        if let Some(t) = line.strip_prefix("@V|") {
            video = video.or(split(t));
        } else if let Some(t) = line.strip_prefix("@L|") {
            list = split(t);
        }
    }
    match (list, video) {
        (Some((title, count)), _) if ok => Ok(Info { title, length: count, json: None }),
        (None, Some((title, length))) if ok && json.is_some() => Ok(Info { title, length, json }),
        _ => Err(explain(&String::from_utf8_lossy(&errors))),
    }
}

fn arguments(r: &Request, tmp: &Path) -> Vec<String> {
    let mut a: Vec<String> = [
        "--windows-filenames", "--no-mtime", "--embed-metadata", "--force-overwrites",
        "--newline", "--progress", "--no-simulate", "-N", "8", "--retries", "5",
        "--progress-template", "download:@P|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(info.vcodec)s|%(info.filesize)s|%(info.playlist_index)s|%(info.n_entries)s",
        "--progress-template", "postprocess:@M",
        "--print", "before_dl:@T|%(title)s|%(height)s", "--print", "after_move:@F|%(filepath)s",
    ].map(String::from).to_vec();
    if is_youtube(&r.url) {
        a.extend(youtube_args(false).map(String::from));
        // пропавший кусок — это ошибка, а не повод молча склеить битый файл
        a.extend(["--abort-on-unavailable-fragments", "--fragment-retries", "10"].map(String::from));
    }
    a.extend(["-P".into(), format!("home:{}", r.folder.display()), "-P".into(), format!("temp:{}", tmp.display())]);
    let mut add = |xs: &[&str]| a.extend(xs.iter().map(|x| x.to_string()));
    if r.audio {
        // M4A у YouTube есть готовый, перекодировать не нужно
        add(&["-f", if r.format == "m4a" { "ba[ext=m4a]/ba/b" } else { "ba/b" }, "-x", "--audio-format", r.format, "-o", "%(title).150B.%(ext)s"]);
        if r.format == "mp3" {
            add(&["--audio-quality", &format!("{}K", r.bitrate)]);
        }
    } else {
        // height в имени, чтобы 1080p и 4K одного ролика не затирали друг друга
        add(&["-o", "%(title).150B%(height& [{}p]|)s.%(ext)s"]);
        let h = r.height;
        match r.format {
            // H.264 + AAC открывается везде; для 1440p и 4K YouTube его не даёт, тогда берётся VP9/AV1
            "mp4" => add(&["-f", "bv*+ba/b", "-S", &format!("res:{h},fps,vcodec:h264,acodec:aac,proto"), "--merge-output-format", "mp4", "--remux-video", "mp4"]),
            "webm" => add(&["-f", "bv*[ext=webm]+ba[ext=webm]/b[ext=webm]/bv*+ba/b", "-S", &format!("res:{h},fps,proto"), "--merge-output-format", "webm/mkv"]),
            _ => add(&["-f", "bv*+ba/b", "-S", &format!("res:{h},fps,proto"), "--merge-output-format", "mkv", "--remux-video", "mkv"]),
        }
    }
    a
}

/// Качает найденный ролик и возвращает путь к готовому файлу.
pub fn download(task: &Task, r: &Request, info: &Info, data: &Path, ev: &dyn Fn(Event)) -> Result<PathBuf, String> {
    ev(Event::Status(tr!("Начинаю загрузку", "Starting the download").into()));
    ev(Event::Progress(0.0));
    let _guard = ENGINE.read();
    fs::create_dir_all(&r.folder).map_err(|e| tr!("Папка недоступна: {e}", "The folder is not available: {e}"))?;
    // недокачанное лежит на том же диске, что и результат, и всегда удаляется
    let tmp = r.folder.join(format!(".skachok-{}", std::process::id()));
    let mut result = run(task, r, info, data, &tmp, ev);
    // Иногда YouTube выдаёт набор ссылок, который сам же сразу отклоняет.
    // Берём новый набор, а если и он не подошёл — полный способ, он надёжнее, но медленнее.
    for full in [false, true] {
        if !is_youtube(&r.url) || !matches!(&result, Err(e) if *e == refused()) || task.check().is_err() {
            break;
        }
        remove_dir(&tmp);
        ev(Event::Progress(0.0));
        ev(Event::Status(tr!("YouTube отклонил загрузку, беру новые ссылки", "YouTube refused the download, getting new links").into()));
        result = find(task, &r.url, data, full).and_then(|info| run(task, r, &info, data, &tmp, ev));
    }
    remove_dir(&tmp);
    remove_dir(&task.temp());
    task.check()?;
    result
}

fn run(task: &Task, r: &Request, info: &Info, data: &Path, tmp: &Path, ev: &dyn Fn(Event)) -> Result<PathBuf, String> {
    let mut cmd = ytdlp(task, data);
    cmd.args(arguments(r, tmp));
    if let Some(json) = &info.json {
        let file = task.temp().join("info.json");
        fs::write(&file, json).map_err(|e| tr!("Не могу записать временный файл: {e}", "Could not write a temporary file: {e}"))?;
        cmd.arg("--load-info-json").arg(file);
    } else {
        cmd.args(["--", &r.url]);
    }
    let mut child = task.spawn(&mut cmd)?;
    let mut speed = Speed::default();
    let errors = read_all(child.stderr.take().unwrap());
    let mut file = None;
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut buf = vec![];
    let mut quality = String::new();
    let mut meter = Meter::default();
    let mut told: Option<(Instant, bool)> = None;
    loop {
        buf.clear();
        if out.read_until(b'\n', &mut buf).unwrap_or(0) == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if let Some(p) = line.strip_prefix("@F|") {
            file = Some(PathBuf::from(p));
        } else if let Some(t) = line.strip_prefix("@T|") {
            if let Some((_, h)) = t.rsplit_once('|') {
                if !r.audio && h.parse::<u32>().is_ok() {
                    quality = format!(" {h}p");
                }
            }
        } else if line.starts_with("@M") {
            ev(Event::Progress(meter.item_done()));
            ev(Event::Status(if r.audio { tr!("Сохраняю звук", "Saving the audio") } else { tr!("Собираю видео", "Putting the video together") }.into()));
        } else if let Some(p) = line.strip_prefix("@P|") {
            let f: Vec<&str> = p.split('|').collect();
            let num = |i: usize| f.get(i).and_then(|x| x.parse::<f64>().ok());
            // оценка (2) скачет при нескольких соединениях, точный размер (4) обычно известен заранее
            let (Some(done), total) = (num(0), num(4).or(num(1)).or(num(2)).unwrap_or(0.0)) else { continue };
            let sound = f.get(3) == Some(&"none");
            let part = if total > 0.0 { (done / total).min(1.0) as f32 } else { 0.0 };
            // видео и звук идут отдельными файлами: 0–90% и 90–100%
            let part = if r.audio { part } else if sound { 0.9 + part * 0.1 } else { part * 0.9 };
            ev(Event::Progress(meter.update(part, num(5).zip(num(6)))));
            let v = speed.update(done);
            // чаще цифры всё равно не прочитать
            if told.is_some_and(|(t, s)| s == sound && t.elapsed() < Duration::from_millis(200)) {
                continue;
            }
            told = Some((Instant::now(), sound));
            let what = if r.audio || sound { tr!("Звук", "Audio") } else { tr!("Видео{quality}", "Video{quality}") };
            let mb = |x: f64| {
                let n = format!("{:.1}", x / 1048576.0);
                if crate::lang::english() { n } else { n.replace('.', ",") }
            };
            let mut s = tr!("{what}: {} из {} МБ", "{what}: {} of {} MB", mb(done), mb(total));
            if let Some(v) = v {
                s += &tr!(", {} МБ/с", ", {} MB/s", mb(v));
            }
            ev(Event::Status(s));
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    match file {
        Some(f) if status.success() => Ok(f),
        _ => Err(explain(&String::from_utf8_lossy(&errors))),
    }
}

/// Общая доля загрузки, которая никогда не идёт назад.
struct Meter {
    whole: f32,
    /// номер ролика и сколько их в плейлисте
    item: (f32, f32),
}

impl Default for Meter {
    fn default() -> Self {
        Meter { whole: 0.0, item: (1.0, 1.0) }
    }
}

impl Meter {
    fn update(&mut self, part: f32, item: Option<(f64, f64)>) -> f32 {
        if let Some((i, n)) = item.filter(|(i, n)| *i >= 1.0 && n >= i) {
            self.item = (i as f32, n as f32);
        }
        self.whole = self.whole.max((self.item.0 - 1.0 + part) / self.item.1);
        self.whole
    }

    fn item_done(&mut self) -> f32 {
        self.update(1.0, None)
    }
}

/// Средняя скорость за последние секунды: мгновенная при нескольких соединениях скачет.
#[derive(Default)]
struct Speed(std::collections::VecDeque<(Instant, f64)>);

impl Speed {
    fn update(&mut self, done: f64) -> Option<f64> {
        let now = Instant::now();
        // начался следующий файл (звук после видео)
        if self.0.back().is_some_and(|b| done < b.1) {
            self.0.clear();
        }
        self.0.push_back((now, done));
        while self.0.len() > 2 && now - self.0[0].0 > Duration::from_secs(4) {
            self.0.pop_front();
        }
        let (t, d) = self.0[0];
        let dt = (now - t).as_secs_f64();
        (dt > 0.5).then(|| (done - d) / dt)
    }
}

fn refused() -> String {
    tr!("Сайт отклонил загрузку. Попробуй ещё раз чуть позже", "The site refused the download. Try again a little later").into()
}

fn explain(err: &str) -> String {
    if err.contains("HTTP Error 403") {
        return refused();
    }
    let last = err.lines().rev().find_map(|l| l.trim().strip_prefix("ERROR: ")).map_or_else(|| tr!("загрузчик не вернул файл", "the downloader returned no file"), String::from);
    let l = last.to_lowercase();
    let has = |xs: &[&str]| xs.iter().any(|x| l.contains(x));
    if has(&["not a bot", "sign in", "log in", "login"]) {
        tr!("Сайт требует вход в аккаунт, скачать не получится", "The site requires signing in, so this cannot be downloaded")
    } else if has(&["unsupported url", "is not a valid url"]) {
        tr!("Эта ссылка не поддерживается", "This link is not supported")
    } else if has(&["private video"]) {
        tr!("Это закрытое видео", "This video is private")
    } else if has(&["unavailable", "not available", "removed", "404"]) {
        tr!("Видео недоступно или удалено", "The video is unavailable or was removed")
    } else if has(&["getaddrinfo", "timed out", "unable to connect", "connection", "resolve"]) {
        tr!("Нет связи с сайтом. Проверь интернет", "Could not reach the site. Check your internet connection")
    } else if has(&["no space left"]) {
        tr!("На диске не хватает места", "Not enough disk space")
    } else {
        tr!("Ошибка: {last}", "Error: {last}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_never_goes_back() {
        let mut m = Meter::default();
        let list = |i: f64| Some((i, 4.0));
        assert_eq!(m.update(0.5, None), 0.5);
        assert_eq!(m.update(0.3, None), 0.5);
        assert_eq!(m.item_done(), 1.0);
        let mut m = Meter::default();
        let got = [m.update(0.9, list(1.0)), m.item_done(), m.update(0.0, list(2.0)), m.update(0.5, list(2.0)), m.update(1.0, list(4.0))];
        assert_eq!(got, [0.225, 0.25, 0.25, 0.375, 1.0]);
    }

    #[test]
    fn updates_itself() {
        let dir = env::temp_dir().join(format!("skachok-update-{}", std::process::id()));
        let (rel, app) = (dir.join("releases"), dir.join("app"));
        let exe = app.join("Мой Skachok (1).exe");
        for d in [&rel, &app] {
            fs::create_dir_all(d).unwrap();
        }
        let base = format!("file:///{}", rel.display()).replace('\\', "/");
        let url = format!("{base}/latest.json");
        let publish = |s: &str| fs::write(rel.join("latest.txt"), s).unwrap();
        let answer = |files: &[&str]| {
            let files: Vec<_> = files.iter().map(|f| format!("{{\"name\": \"{f}\", \"browser_download_url\": \"{base}/{f}\"}}")).collect();
            // в тексте релиза могут быть похожие слова
            let body = r#"\"browser_download_url\": \"file:///x/latest.txt\""#;
            fs::write(rel.join("latest.json"), format!("{{\"body\": \"{body}\", \"assets\": [{}]}}", files.join(","))).unwrap();
        };
        let state = || (fs::read_to_string(&exe).unwrap(), fs::read_dir(&app).unwrap().count());
        fs::write(&exe, "старый").unwrap();
        fs::write(rel.join("Skachok.exe"), "новый").unwrap();
        let hash = sha256("новый".as_bytes());

        // релиза нет, мусор вместо версии, та же и более старая версия, чужая контрольная сумма
        assert!(self_update(&url, "1.9.0", &exe).is_err());
        publish(&format!("1.10.0 {hash}"));
        for files in [&[][..], &["latest.txt"], &["Skachok.exe"]] {
            answer(files);
            assert!(self_update(&url, "1.9.0", &exe).is_err());
            assert_eq!(state(), ("старый".into(), 1));
        }
        answer(&["latest.txt", "Skachok-Full-Portable.zip", "Skachok.exe"]);
        for (text, ok) in [
            ("<html>".to_string(), false), ("1.10 abc".into(), false), (format!("1.10.0 {}", "0".repeat(64)), false),
            (format!("1.9.0 {hash}"), true), (format!("1.8.7 {hash}"), true),
        ] {
            publish(&text);
            let r = self_update(&url, "1.9.0", &exe);
            assert_eq!(r.is_ok(), ok, "{text}");
            assert_eq!(r.ok().flatten(), None);
            assert_eq!(state(), ("старый".into(), 1), "{text}");
        }

        // 1.10.0 новее 1.9.0, хотя по алфавиту меньше
        publish(&format!("1.10.0 {hash}\n"));
        assert_eq!(self_update(&url, "1.9.0", &exe).unwrap().as_deref(), Some("1.10.0"));
        assert_eq!(state(), ("новый".into(), 2));
        clean_update(&exe);
        assert_eq!(state(), ("новый".into(), 1));
        fs::remove_dir_all(dir).unwrap();
    }

    /// Настоящие скачивания: cargo test --release -- --ignored --nocapture
    /// TEST_ONLY=mp4:2160,mkv:720 оставляет только нужные, чтобы гонять части параллельно.
    #[test]
    #[ignore]
    fn real_downloads() {
        let folder = env::current_dir().unwrap().join(format!("target/test/загрузки-{}", std::process::id()));
        let data = env::current_dir().unwrap().join("target/test/данные");
        for (audio, height, format) in [
            (true, 0, "mp3"), (true, 0, "m4a"), (true, 0, "opus"), (true, 0, "wav"),
            (false, 1080, "mp4"), (false, 2160, "mp4"), (false, 480, "webm"), (false, 720, "mkv"),
        ] {
            let only = env::var("TEST_ONLY").unwrap_or_default();
            if !only.is_empty() && !only.split(',').any(|x| x == format!("{format}:{height}")) {
                continue;
            }
            let url = env::var(if height > 720 { "TEST_HD" } else { "TEST_URL" }).unwrap();
            let r = Request { url, audio, height, format, bitrate: 192, folder: folder.clone() };
            let last = Mutex::new(String::new());
            let t0 = Instant::now();
            let mut info = lookup(&Task::new(), &r.url, &data, &|_| ()).unwrap();
            if env::var("TEST_REFUSED").is_ok() {
                // испорченная подпись в адресах: YouTube ответит 403
                let json = String::from_utf8(info.json.take().unwrap()).unwrap();
                info.json = Some(json.replace("&sig=", "&sig=A").into_bytes());
            }
            let found = t0.elapsed();
            let f = download(&Task::new(), &r, &info, &data, &|e| if let Event::Status(s) = e { if s.contains("отклонил") { println!("{s}") } *last.lock().unwrap() = s });
            println!("{format} {height}: {} [{}], поиск {found:.1?}, всего {:.1?}, {f:?} | {}", info.title, info.length, t0.elapsed(), last.lock().unwrap());
            assert!(f.unwrap().extension().unwrap() == format);
        }
        println!("плохая ссылка: {:?}", lookup(&Task::new(), "https://example.com/", &data, &|_| ()).err());
        assert!(!fs::read_dir(&folder).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().starts_with(".skachok")));
    }
}
