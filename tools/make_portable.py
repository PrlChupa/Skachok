"""Собирает dist/Skachok-Full-Portable.zip: exe и все компоненты, интернет нужен только для самих роликов.

Компоненты берутся из dist/SkachokData/engine, личные настройки в архив не попадают.
Тексты лицензий лежат в target/pack.
"""
import hashlib, pathlib, re, zipfile

root = pathlib.Path(__file__).parent.parent
dist, engine, pack = root / "dist", root / "dist/SkachokData/engine", root / "target/pack"
readme = """Skachok, full portable version

1. Extract the whole archive to any folder or a USB stick.
2. Run Skachok.exe, paste a link and press Download.

Keep the SkachokData folder next to Skachok.exe: it holds everything the app needs.
If Windows shows a warning, click "More info", then "Run anyway". The app is not signed.

You need 64-bit Windows 10 (1803) or later.
https://github.com/PrlChupa/Skachok

----------------------------------------

Skachok, полная портативная версия

1. Распакуй архив целиком в любую папку или на флешку.
2. Запусти Skachok.exe, вставь ссылку и нажми "Скачать".

Папка SkachokData должна лежать рядом с Skachok.exe: в ней всё нужное для работы.
Если Windows показывает предупреждение, нажми "Подробнее", затем "Выполнить в любом случае".
Программа не подписана, поэтому такое бывает.

Нужна 64-битная Windows 10 (1803) или новее.
Страница программы: https://github.com/PrlChupa/Skachok
"""
parts = """This archive includes separate programs by other authors.
В архив входят отдельные программы других авторов:

yt-dlp    https://github.com/yt-dlp/yt-dlp (Unlicense; сборка exe содержит компоненты под GPLv3+)
ffmpeg    6.1.1, GPLv3. Сборка: https://github.com/eugeneware/ffmpeg-static/releases/tag/b6.1.1
          Исходный код: https://ffmpeg.org/releases/ffmpeg-6.1.1.tar.xz
QuickJS   https://github.com/quickjs-ng/quickjs/tree/v0.18.0 (MIT)
"""
out = dist / "Skachok-Full-Portable.zip"
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    text = lambda n, s: z.writestr("Skachok/" + n, ("\ufeff" + s).replace("\n", "\r\n"), zipfile.ZIP_DEFLATED)
    z.write(dist / "Skachok.exe", "Skachok/Skachok.exe")
    files = [engine / f for f in ("ffmpeg.exe", "qjs.exe", "yt-dlp.sha256")]
    files += sorted(f for f in (engine / "yt-dlp").rglob("*") if f.is_file())
    for f in files:
        z.write(f, "Skachok/SkachokData/engine/" + f.relative_to(engine).as_posix())
    text("README.txt", readme)
    text("licenses/README.txt", parts)
    for f in ("GPL-3.0.txt", "QuickJS-ng.txt", "yt-dlp.txt"):
        z.write(pack / f, "Skachok/licenses/" + f)
    print(len(z.namelist()), "файлов")
print(out.stat().st_size // 1048576, "МБ")

# По этому файлу программа узнаёт о новой версии: его надо приложить к релизу
version = re.search(r'^version = "(.+)"', (root / "Cargo.toml").read_text("utf-8"), re.M)[1]
digest = hashlib.sha256((dist / "Skachok.exe").read_bytes()).hexdigest()
(dist / "latest.txt").write_text(f"{version} {digest}\n", "utf-8", newline="\n")
print("latest.txt:", version, digest)
