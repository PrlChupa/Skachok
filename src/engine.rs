//! Скачивание движка (yt-dlp, ffmpeg, QuickJS) и запуск yt-dlp.
use std::{
    env, fs,
    io::{BufRead, BufReader, Read},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst}, Mutex},
    time::{Duration, SystemTime},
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

pub enum Event {
    Status(String),
    /// 0.0..=1.0
    Progress(f32),
}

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

static CANCEL: AtomicBool = AtomicBool::new(false);
static JOB: AtomicIsize = AtomicIsize::new(0);
/// Движок нельзя обновлять и использовать одновременно.
static ENGINE: Mutex<()> = Mutex::new(());

/// Job Object: вместе с ним завершаются yt-dlp и все его дочерние процессы,
/// даже если само приложение упало.
pub fn init() {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as _, std::mem::size_of_val(&info) as u32);
        JOB.store(job, SeqCst);
    }
}

pub fn cancel() {
    CANCEL.store(true, SeqCst);
    unsafe { TerminateJobObject(JOB.load(SeqCst), 1) };
}

fn cancelled() -> bool {
    CANCEL.load(SeqCst)
}

fn spawn(cmd: &mut Command) -> Result<std::process::Child, String> {
    let child = cmd.stdin(Stdio::null()).creation_flags(NO_WINDOW).spawn().map_err(|e| format!("Не запускается загрузчик: {e}"))?;
    unsafe { AssignProcessToJobObject(JOB.load(SeqCst), child.as_raw_handle() as isize) };
    if cancelled() {
        unsafe { TerminateJobObject(JOB.load(SeqCst), 1) };
    }
    Ok(child)
}

fn sha256(data: &[u8]) -> String {
    let mut h = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), data.len() as u32, h.as_mut_ptr(), 32) };
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Скачивает файл системным curl (есть в Windows 10 1803 и новее).
fn fetch(url: &str, to: &Path, size_mb: f32, name: &str, ev: &dyn Fn(Event)) -> Result<Vec<u8>, String> {
    let _ = fs::remove_file(to);
    let curl = PathBuf::from(env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\curl.exe");
    let mut child = spawn(
        Command::new(curl)
            .args(["-q", "-fsSL", "--retry", "3", "--connect-timeout", "20", "--proto", "=https", "--proto-redir", "=https", "-o"])
            .arg(to).arg(url).stdout(Stdio::null()).stderr(Stdio::null()),
    )?;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        let mb = fs::metadata(to).map(|m| m.len()).unwrap_or(0) as f32 / 1048576.0;
        ev(Event::Status(format!("Первый запуск: загружаю {name}, {mb:.0} из {size_mb:.0} МБ")));
        ev(Event::Progress((mb / size_mb).min(1.0)));
        std::thread::sleep(Duration::from_millis(150));
    };
    if cancelled() {
        let _ = fs::remove_file(to);
        return Err("Отменено".into());
    }
    if !status.success() {
        let _ = fs::remove_file(to);
        return Err(format!("Не удалось загрузить {name}. Проверь интернет"));
    }
    fs::read(to).map_err(|e| e.to_string())
}

fn install(url: &str, hash: &str, dest: &Path, size_mb: f32, name: &str, ev: &dyn Fn(Event)) -> Result<(), String> {
    let part = dest.with_extension("part");
    let mut data = fetch(url, &part, size_mb, name, ev)?;
    let ok = sha256(&data) == hash;
    let _ = fs::remove_file(&part);
    if !ok {
        return Err(format!("Файл {name} повреждён при загрузке. Попробуй ещё раз"));
    }
    if url.ends_with(".gz") {
        data = gunzip(&data).ok_or("Не удалось распаковать ffmpeg")?;
    }
    fs::write(&part, data).and_then(|_| fs::rename(&part, dest)).map_err(|e| format!("Не могу сохранить {name}: {e}"))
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

fn ensure(dir: &Path, ev: &dyn Fn(Event)) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Не могу создать папку: {e}"))?;
    let yt = dir.join("yt-dlp.exe");
    if !yt.exists() {
        let sums = fetch(&format!("{YTDLP}SHA2-256SUMS"), &dir.join("sums.part"), 1.0, "yt-dlp", ev)?;
        let _ = fs::remove_file(dir.join("sums.part"));
        let sums = String::from_utf8_lossy(&sums).into_owned();
        let hash = sums.lines().find_map(|l| l.strip_suffix("  yt-dlp.exe")).ok_or("Не нашёл контрольную сумму yt-dlp")?;
        install(&format!("{YTDLP}yt-dlp.exe"), hash, &yt, 22.0, "yt-dlp", ev)?;
        let _ = fs::write(dir.join("updated"), b"");
    }
    for ((url, hash), file, mb, name) in [(QJS, "qjs.exe", 1.5, "QuickJS"), (FFMPEG, "ffmpeg.exe", 28.0, "ffmpeg")] {
        let dest = dir.join(file);
        if !dest.exists() {
            install(url, hash, &dest, mb, name, ev)?;
        }
    }
    Ok(())
}

/// Раз в сутки обновляет yt-dlp: YouTube часто меняется, старые версии ломаются.
pub fn update(data: &Path) {
    let dir = data.join("engine");
    let _guard = ENGINE.lock();
    let stamp = dir.join("updated");
    let fresh = fs::metadata(&stamp).and_then(|m| m.modified()).ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|d| d < Duration::from_secs(86400));
    let yt = dir.join("yt-dlp.exe");
    if fresh || !yt.exists() {
        return;
    }
    let child = spawn(Command::new(yt).args(["--ignore-config", "-U"]).stdout(Stdio::null()).stderr(Stdio::null()));
    if child.and_then(|mut c| c.wait().map_err(|e| e.to_string())).is_ok_and(|s| s.success()) {
        let _ = fs::write(stamp, b"");
    }
}

fn arguments(r: &Request, data: &Path, tmp: &Path) -> Vec<String> {
    let eng = data.join("engine");
    let p = |x: &Path| x.to_string_lossy().into_owned();
    let mut a: Vec<String> = [
        "--ignore-config", "--no-playlist", "--windows-filenames", "--no-mtime", "--embed-metadata", "--force-overwrites",
        "--encoding", "utf-8", "--color", "never", "--newline", "--progress", "--no-simulate", "-N", "4", "--retries", "5",
        "--progress-template", "download:@P|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(info.vcodec)s",
        "--progress-template", "postprocess:@M",
        "--print", "before_dl:@T|%(title)s|%(height)s", "--print", "after_move:@F|%(filepath)s",
    ].map(String::from).to_vec();
    a.extend(["--js-runtimes".into(), format!("quickjs:{}", p(&eng.join("qjs.exe")))]);
    a.extend(["--ffmpeg-location".into(), p(&eng)]);
    a.extend(["--cache-dir".into(), p(&data.join("cache"))]);
    a.extend(["-P".into(), format!("home:{}", p(&r.folder)), "-P".into(), format!("temp:{}", p(tmp))]);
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
    a.extend(["--".into(), r.url.clone()]);
    a
}

/// Качает ссылку и возвращает путь к готовому файлу.
pub fn download(r: &Request, data: &Path, ev: &dyn Fn(Event)) -> Result<PathBuf, String> {
    CANCEL.store(false, SeqCst);
    ev(Event::Status("Проверяю компоненты".into()));
    let _guard = ENGINE.lock();
    if cancelled() {
        return Err("Отменено".into());
    }
    ensure(&data.join("engine"), ev)?;
    fs::create_dir_all(&r.folder).map_err(|e| format!("Папка недоступна: {e}"))?;
    // недокачанное лежит на том же диске, что и результат, и всегда удаляется
    let tmp = r.folder.join(format!(".skachok-{}", std::process::id()));
    let unpack = env::temp_dir().join(format!("skachok-{}", std::process::id()));
    let _ = fs::create_dir_all(&unpack);
    ev(Event::Progress(0.0));
    ev(Event::Status("Получаю информацию о видео".into()));
    let result = run(r, data, &tmp, &unpack, ev);
    for d in [&tmp, &unpack] {
        for _ in 0..10 {
            if !d.exists() || fs::remove_dir_all(d).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    if cancelled() { Err("Отменено".into()) } else { result }
}

fn run(r: &Request, data: &Path, tmp: &Path, unpack: &Path, ev: &dyn Fn(Event)) -> Result<PathBuf, String> {
    let mut child = spawn(
        Command::new(data.join("engine/yt-dlp.exe")).args(arguments(r, data, tmp))
            .env("TMP", unpack).env("TEMP", unpack).env("PYTHONIOENCODING", "utf-8")
            .stdout(Stdio::piped()).stderr(Stdio::piped()),
    )?;
    let mut err = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = err.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let mut file = None;
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut buf = vec![];
    let mut quality = String::new();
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
            ev(Event::Progress(1.0));
            ev(Event::Status(if r.audio { "Сохраняю звук" } else { "Собираю видео" }.into()));
        } else if let Some(p) = line.strip_prefix("@P|") {
            let f: Vec<&str> = p.split('|').collect();
            let num = |i: usize| f.get(i).and_then(|x| x.parse::<f64>().ok());
            let (Some(done), total) = (num(0), num(1).or(num(2)).unwrap_or(0.0)) else { continue };
            let sound = f.get(4) == Some(&"none");
            let part = if total > 0.0 { (done / total).min(1.0) as f32 } else { 0.0 };
            // видео и звук идут отдельными файлами: 0–90% и 90–100%
            ev(Event::Progress(if r.audio { part } else if sound { 0.9 + part * 0.1 } else { part * 0.9 }));
            let what = if r.audio || sound { "Звук".to_string() } else { format!("Видео{quality}") };
            let mb = |x: f64| format!("{:.1}", x / 1048576.0).replace('.', ",");
            let mut s = format!("{what}: {} из {} МБ", mb(done), mb(total));
            if let Some(v) = num(3) {
                s += &format!(", {} МБ/с", mb(v));
            }
            ev(Event::Status(s));
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    match file {
        Some(f) if status.success() => Ok(f),
        _ => Err(explain(&errors)),
    }
}

fn explain(err: &str) -> String {
    let last = err.lines().rev().find_map(|l| l.trim().strip_prefix("ERROR: ")).unwrap_or("загрузчик не вернул файл");
    let l = last.to_lowercase();
    let has = |xs: &[&str]| xs.iter().any(|x| l.contains(x));
    let s = if has(&["not a bot", "sign in", "log in", "login"]) {
        "Сайт требует вход в аккаунт, скачать не получится"
    } else if has(&["unsupported url", "is not a valid url"]) {
        "Эта ссылка не поддерживается"
    } else if has(&["private video"]) {
        "Это закрытое видео"
    } else if has(&["unavailable", "not available", "removed", "404"]) {
        "Видео недоступно или удалено"
    } else if has(&["getaddrinfo", "timed out", "unable to connect", "connection", "resolve"]) {
        "Нет связи с сайтом. Проверь интернет"
    } else if has(&["no space left"]) {
        "На диске не хватает места"
    } else {
        return format!("Ошибка: {last}");
    };
    s.into()
}

pub fn shutdown() {
    cancel();
    unsafe { CloseHandle(JOB.swap(0, SeqCst)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Настоящие скачивания: cargo test --release -- --ignored --nocapture
    /// TEST_ONLY=mp4:2160,mkv:720 оставляет только нужные, чтобы гонять части параллельно.
    #[test]
    #[ignore]
    fn real_downloads() {
        init();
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
            let f = download(&r, &data, &|e| if let Event::Status(s) = e { *last.lock().unwrap() = s });
            println!("{format} {height}: {f:?} | {}", last.lock().unwrap());
            assert!(f.unwrap().extension().unwrap() == format);
        }
        let bad = Request { url: "https://example.com/".into(), audio: true, height: 0, format: "mp3", bitrate: 192, folder: folder.clone() };
        println!("плохая ссылка: {:?}", download(&bad, &data, &|_| ()));
        assert!(!fs::read_dir(&folder).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().starts_with(".skachok")));
    }
}
