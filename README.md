**RU** [Русский](#русский) | **EN** [English](#english)

# SCX — внешний вычислительный хост для ScrapComputers

<a id="русский"></a>

SCX переносит исполнение Lua-компьютеров, растрирование дисплеев и отрисовку
камеры ScrapComputers из игры во внешний процесс **`scx-host.exe`** (Rust +
LuaJIT) и нативный мост **`scxbridge.dll`**. Совместимость сохранена:
localId мода, старые миры, существующие скрипты, мультиплеер (считает только хост мира,
клиенты рендерят синхронизированные дисплеи).

> Это некоммерческая модификация ScrapComputers. Оригинальный код
> ScrapComputers Team не перераспространяется здесь целиком — только
> SCX-специфичные файлы и патчи; для сборки нужен установленный воркшоп-мод.
> Лицензия и уведомление: [`SCX-LICENSE.txt`](SCX-LICENSE.txt),
> [`SCX-NOTICE.txt`](SCX-NOTICE.txt).

## Требования

1. **Scrap Mechanic** (Windows 10/11 x64).
2. **ScrapComputers** из Steam Workshop: <https://steamcommunity.com/sharedfiles/filedetails/?id=3269912087>
3. **Retrofit** — **обязательно**, устанавливается **ДО** SCX. Это нативный
   DLL-мод, который загружает `scxbridge.dll` из `Release\DLLModules`.
   - **Установка (exe с GitHub):** закрой Scrap Mechanic и запусти
     `Retrofit-1.0.1-setup.exe` со страницы релиза
     <https://github.com/Ribbonfire/Retrofit/releases/tag/v1.0.1>.
     Setup сам находит Scrap Mechanic через Steam и ставит SM-DLL-Injector +
     Retrofit (есть и zip для ручной установки). Setup не подписан кодом —
     Windows может предупредить (SHA-256 setup:
     `3b04098d54c74a0c6d8594a7cd7aaddae17b02b93ffd1d5fd11ef28ec622b983`).
   - **Подписка на Steam Workshop:**
     <https://steamcommunity.com/sharedfiles/filedetails/?id=3857929703> —
     тоже обязательна: через неё Retrofit обновляется, а без подписки он
     отключается через несколько секунд после появления главного меню. Setup
     сам предложит подписаться (можно подписаться заранее).
   - Требования Retrofit: Scrap Mechanic 1.1 (сделано на 1.1.0.915, проверено
     на 1.1.0.917) и процессор с AVX2 + FMA (Intel Haswell или новее, любой
     AMD Ryzen).

   Без Retrofit `scxbridge.dll` не загрузится и SCX не будет работать
   (установщик SCX проверяет наличие Retrofit и предупреждает, если его нет).

4. Все игроки ставят **один и тот же** пакет SCX (одинаковый `scx-setup.exe`):
   формат mirror-блоков в сети должен совпадать.

## Установка

1. Установите ScrapComputers из Workshop; установите **Retrofit**
   (`Retrofit-1.0.1-setup.exe` с GitHub, игра закрыта) и подпишитесь на его
   Workshop-элемент (см. «Требования»). Запустите игру один раз, чтобы моды
   подгрузились, затем закройте.
2. Скачайте [`SCX-v0.1.0.zip`](https://github.com/NordManF/SCX/releases) из
   раздела Releases и распакуйте.
3. Закройте Scrap Mechanic.
4. Запустите `scx-setup.exe` (двойной клик) и выберите `1`, или из консоли:
   `scx-setup.exe --install`.
5. Дождитесь `SCX installed.` и запустите игру из Steam.

Проверка: `scx-setup.exe --verify` → `Verification OK.`

Откат: закройте игру, `scx-setup.exe --uninstall` (оригинальные файлы мода
восстанавливаются из бэкапа, файлы SCX удаляются).

## Что внутри

- **Lua-компьютеры** исполняются в `scx-host` (LuaJIT, песочница, watchdog,
  бюджет времени); игра — тонкий мост RPC/команд.
- **Дисплеи (mirror)**: 16 слотов `SCXScreen_0..15` (1024×1024), растеризация
  примитивов и текста в Rust, транспорт RGB24 + base91 + RLE/bbox-дельты,
  локальный bypass для host-игрока, частичная GPU-загрузка (`D3D11_BOX`).
- **Нативный multidisplay** (span 2+ дисплеев): канвас в Rust,
  `update()` блитит срезы в физические дисплеи; touch/hide/show пробрасываются.
- **Камера**: рендер цветов и отрисовка в Rust, ray build в игре, кеши,
  внутреннее разрешение ≤96 строк, батчинг слайсов.
- **Команды/состояние**: батч void-команд (`Terminal.send`, `Light.setColor`,
  `Display.hide/show/…`, `sc.setReg`, звук) и delta-снапшот состояния
  (tick/time/power/registers/displays+touch).
- **Данные мода с диска**: шрифты (изолированный Lua-state + кэш),
  `examples.json`, список языков; быстрый `json.lua`.
- **RPC-объекты**: Hologram object (`getObject`) и Antenna
  (`NetworkPort.getAntenna()`) работают через `$h`-хендлы и прокси-методы.
- **Дополнительные API хоста**:
  - `sc.http.get(url, callback[, timeout_ms])` — асинхронный HTTP(S) GET через
    WinHTTP хоста (callback `(ok, status, body_or_err)`, до 8 параллельных
    запросов, таймаут 1–60 с, лимит ответа 4 МБ);
  - `coroutine` (create/resume/yield/wrap/status) в песочнице LuaJIT;
  - `sc.net.send(channel, data)` / `sc.net.recv(channel)` — виртуальная LAN-шина
    между компьютерами одного мира (broadcast по каналу, отправитель себя не
    получает, очередь до 256 сообщений на канал);
  - `sc.fs.read/write/append/exists/isdir/mkdir/remove/list/flush` — файловое
    дерево на Hard Drive (хранится в ключе `__scx_fs` блоба диска, каждая
    запись сохраняется через `load`/`save`, данные других ключей не затрагиваются);
  - `sc.perf.mem_kb()/peak_kb()/reset_peak()/cpu_ms()` — метрики памяти Lua и CPU;
  - `sc.font.register(name, fontTable)` — свой bitmap-шрифт в формате
    `{fontWidth, fontHeight, charset, errorChar}`; `display.drawSprite(x, y, w, h,
    pixels[, transparent])` — блит изображения (row-major таблица цветов);
    `display.drawJpeg(x, y, w, h, bytes[, transparent])` — декодирование JPEG
    в Rust-хосте и блит с масштабированием (тело `sc.http.get` бинарно-безопасно);
  - `sc.openUrl(url)` — открыть http(s)-ссылку в системном браузере на ПК,
    где запущен `scx-host` (ShellExecuteW);
  - `sc.player.play(urlOrId[, {display=..., speaker=..., x=1, y=1, w=..., h=..., volume=0..1, audio=..., audioDelay=...}])` /
    `sc.player.stop()` / `sc.player.status()` / `sc.player.setAudioDelay(sec)` /
    `sc.player.pause()` / `sc.player.resume()` / `sc.player.togglePause()` /
    `sc.player.isPaused()` / `sc.player.seek(sec)` / `sc.player.seekBy(dsec)` /
    `sc.player.setVolume(0..1)` / `sc.player.getVolume()` /
    `sc.player.getPosition()` / `sc.player.getDuration()` / `sc.player.getState()` —
    встроенный медиаплеер: видео декодируется в хосте (`yt-dlp` + `ffmpeg`,
    первый запуск сам скачивает их в `%LOCALAPPDATA%\SCX\bin`) и выводится на
    весь дисплей или в заданный прямоугольник `x, y, w, h` (1-based, 30 fps,
    letterbox), чтобы Lua-UI жил вокруг видео. Режимы `opts.audio`:
    - `"speaker"` (по умолчанию) — через игровой `Speaker` (позиционный
      3D-эффект от колонки, слышно всем в мире): аудио-поток анализируется
      (тон, громкость, ритм) и синтезируется нотами `AUDIO0..9`;
    - `"net"` — **реальный звук** (Opus 128 кбит/с): слышно на ПК, где работает
      `scx-host` (хост мира), а в мультиплеере — **у всех игроков** через
      Steam P2P (каждый клиент играет поток на своей звуковой карте, NAT
      обходится relay Steam, ввод IP/портов не нужен). Громкость = `volume`
      сессии × затухание с расстоянием от дисплея-источника (1.0 ближе 3 м → 0
      дальше 32 м); в MP `volume` передаётся клиентам автоматически, а
      перемотка/пауза шлют перезапуск потока (`PKT_RESTART`).
      `opts.audioDelay` (секунды) сдвигает звук у клиентов позже для синхрона
      с видео (по умолчанию авто: по задержке игровой сети и Steam P2P,
      подстраивается на лету через `sc.player.setAudioDelay(sec)`);
    - `"pc"` — реальный звук только на ПК-хоста (без раздачи клиентам, с тем же
      `volume` и затуханием по расстоянию от дисплея);
    - `"both"` — `pc` + `speaker`, `"none"` — без звука.
- **YouTube-библиотека** [`samples/yt.lua`](samples/yt.lua) для будущего
  браузера SC-OS: `yt.search(query, cb)` (парсинг `youtube.com/results`:
  id/title/channel/length/views), `yt.trending(cb)`, `yt.oembed(id, cb)`,
  `yt.fetchThumbnail(id, cb)` (JPEG-обложка), `yt.extractId(url)`,
  `yt.drawCard(...)`, `yt.watch(id, opts)` — воспроизведение ВНУТРИ дисплея
  (или прямоугольника `x, y, w, h`) через `sc.player`, `yt.play(id)` — открыть
  в системном браузере через `sc.openUrl`. Демо-страница:
  [`samples/yt_demo.lua`](samples/yt_demo.lua): стартует с официальной
  страницы `https://www.youtube.com/` (с fallback на `trending now`, если
  лента пустая для HTTP-клиента), а при открытии ролика показывает watch-страницу
  как на YouTube (16:9 плеер слева, заголовок/канал/прогресс-бар/кнопки под
  ним, рекомендации справа или ниже на узких экранах; частичная перерисовка
  только вокруг области видео). Управление с клавиатуры: на главной `0/h` —
  главная, `1–4` — поиск, `w/s`/стрелки — выбор, `e`/Enter — открыть,
  `o/b` — браузер, `r` — обновить, `m` — режим звука; на watch-странице
  Space/`k` — пауза/продолжить, `←/→` (`j/l`) — перемотка ∓5 с, `↑/↓` (`-/+`) —
  громкость ±10%, `n/p` — след./пред. видео, `b`/Esc/BackSpace — назад,
  `q` — стоп, `m` — режим звука, `[`/`]` — задержка ∓0.1 с, `a` — авто.
  Поддерживается и тач: карточки, чипсы фильтров, тап по видео (пауза),
  прогресс-бар (seek), кнопки и рекомендации.
  Плеер останавливается при выключении питания/сбросе/закрытии компьютера.

- **Отдельные библиотеки для SC-OS** (независимы, можно включать по одной):
  - [`samples/https.lua`](samples/https.lua) — общий асинхронный HTTP(S)-клиент
    поверх `sc.http`: `get/getText/getJson/cancel/encode/buildQuery`
    (бинарно-безопасное тело, JSON-парсинг, таймауты);
  - [`samples/player.lua`](samples/player.lua) — общий медиаплеер поверх
    `sc.player`: `play/stop/status/isPlaying/isBusy/poll/checkTouchStop/drawLoading`,
    источники — YouTube id/URL, прямой https-видео-URL или локальный файл на ПК
    хоста;
  - [`samples/yt.lua`](samples/yt.lua) — YouTube-слой поверх них (поиск,
    обложки, oEmbed, `yt.watch`/`yt.play`).

Примеры: [`samples/scx_extras_demo.lua`](samples/scx_extras_demo.lua) (корутины,
метрики, fs, LAN, HTTP, свой шрифт и спрайт), [`samples/yt_demo.lua`](samples/yt_demo.lua)
(YouTube-страница с обложками), [`samples/youtube_demo.lua`](samples/youtube_demo.lua)
(простой HTTP-запрос) и [`samples/badapple_512.lua`](samples/badapple_512.lua).

Подробности: [`docs/PROTOCOL.md`](docs/PROTOCOL.md).

## Структура репозитория

```
host/       scx-host.exe: Rust + LuaJIT, песочница, дисплеи, шрифты, камера
plugin/     scxbridge.dll: IAT-хуки D3D11/Lua, транспорт, mirror-декодер (RLE/raw)
installer/  scx-setup.exe: оверлей поверх воркшоп-мода, бэкап, откат, verify
mod-src/    SCX-скрипты мода: SCXVM.lua, SCXBridge.lua, SCX/json.lua, bus/transport
screen-src/ TGA/rend/json ассеты экранов SCXScreen_0..15
tools/      генератор экранных ассетов
samples/    примеры и библиотеки (https.lua, player.lua, yt.lua, yt_demo.lua, scx_extras_demo.lua, youtube_demo.lua, badapple_512.lua)
docs/       протокол
patch_mod.py, sync_modules.py  — подготовка overlay и модулей для сборки
```

## Сборка из исходников

Нужны: Rust (cargo), Python 3, установленные Scrap Mechanic + ScrapComputers
из Workshop. Путь к воркшоп-моду по умолчанию
`D:\SteamLibrary\steamapps\workshop\content\387990\3269912087`; другой путь
задаётся переменной окружения `SCX_MOD_DIR`.

В репозиторий не входят (не перераспространяются) модули ScrapComputers,
копии оригинальных скриптов мода и собранные бинарники; они готовятся локально:

```powershell
# 1. Модули ScrapComputers для встраивания в scx-host (host/src/lua/mods)
python sync_modules.py

# 2. Overlay мода (mod-build): патчи Computer.lua, Display.lua, Camera.lua,
#    toolset, экранные ассеты. Нужны оригинальные (не пропатченные) файлы
#    мода — если SCX уже установлен, сначала scx-setup.exe --uninstall.
python patch_mod.py

# 3. Хост и мост
cargo build --manifest-path host/Cargo.toml --release
cargo build --manifest-path plugin/Cargo.toml --release

# 4. Ассеты установщика
copy host\target\release\scx-host.exe installer\assets\scx-host.exe
copy plugin\target\release\scxbridge.dll installer\assets\scxbridge.dll
xcopy /E /I mod-build installer\assets\mod

# 5. Установщик
cargo build --manifest-path installer\Cargo.toml --release
# результат: installer\target\release\scx-setup.exe
```

## Лицензия и благодарности

- Модификация распространяется на некоммерческих условиях лицензии
  **ScrapComputers Source-Available License (2025)** — полный текст в
  [`SCX-LICENSE.txt`](SCX-LICENSE.txt), изменения перечислены в
  [`SCX-NOTICE.txt`](SCX-NOTICE.txt). Все права на оригинальный ScrapComputers
  принадлежат ScrapComputers Team.
- [Retrofit](https://github.com/Ribbonfire/Retrofit) (внутри SM-DLL-Injector)
  — загружает `scxbridge.dll`; не входит в этот репозиторий.
- Rust, [mlua](https://github.com/mlua-rs/mlua), LuaJIT.


---

<a id="english"></a>

# SCX — external compute host for ScrapComputers (English)

SCX moves ScrapComputers Lua computer execution, display rasterization and
camera rendering out of the game into an external process **`scx-host.exe`**
(Rust + LuaJIT) with a native bridge **`scxbridge.dll`**. Compatibility is
preserved: mod localId, old worlds, existing scripts, multiplayer (only the world host
computes; clients only render the synced displays).

> This is a non-commercial modification of ScrapComputers. The original
> ScrapComputers Team code is not redistributed here in full — only
> SCX-specific files and patches; building requires the installed Workshop
> mod. License and notice: [`SCX-LICENSE.txt`](SCX-LICENSE.txt),
> [`SCX-NOTICE.txt`](SCX-NOTICE.txt).

## Requirements

1. **Scrap Mechanic** (Windows 10/11 x64).
2. **ScrapComputers** from Steam Workshop: <https://steamcommunity.com/sharedfiles/filedetails/?id=3269912087>
3. **Retrofit** — **required**, install it **before** SCX. It is a native DLL
   mod that loads `scxbridge.dll` from `Release\DLLModules`.
   - **Install (exe from GitHub):** close Scrap Mechanic and run
     `Retrofit-1.0.1-setup.exe` from the release page
     <https://github.com/Ribbonfire/Retrofit/releases/tag/v1.0.1>. The setup
     finds Scrap Mechanic through Steam and installs SM-DLL-Injector + Retrofit
     (a zip for manual installation is also available). The setup is not
     code-signed, so Windows may warn (setup SHA-256:
     `3b04098d54c74a0c6d8594a7cd7aaddae17b02b93ffd1d5fd11ef28ec622b983`).
   - **Steam Workshop subscription:**
     <https://steamcommunity.com/sharedfiles/filedetails/?id=3857929703> —
     also required: Retrofit updates itself through it and disables itself a
     few seconds after the main menu appears without a subscription. The setup
     offers to subscribe (you can subscribe in advance).
   - Retrofit requirements: Scrap Mechanic 1.1 (built on 1.1.0.915, checked on
     1.1.0.917) and a CPU with AVX2 + FMA (Intel Haswell or newer, any AMD
     Ryzen).

   Without Retrofit `scxbridge.dll` will not be loaded and SCX will not work
   (the SCX installer checks for Retrofit and prints a warning if it is missing).

   > **Why Retrofit?** SCX does not use Retrofit's own features (faster
   > physics, community skins, bigger maps, editors). SCX only needs its
   > installer: the Retrofit setup installs **SM-DLL-Injector** (and Retrofit)
   > into `Release\DLLModules`, and SM-DLL-Injector is what loads
   > `scxbridge.dll` into Scrap Mechanic. In other words, the Retrofit
   > installer is used as a convenient installer for SM-DLL-Injector, while
   > Retrofit itself is just an extra feature pack that comes along. SCX does
   > not call Retrofit's API; `scxbridge.dll` only needs SM-DLL-Injector to
   > load `Release\DLLModules\scxbridge.dll`.

4. Every player must install the **same** SCX package (the same
   `scx-setup.exe`): the network mirror-block format must match.

## Installation

1. Install ScrapComputers from the Workshop; install **Retrofit**
   (`Retrofit-1.0.1-setup.exe` from GitHub, with the game closed) and subscribe
   to its Workshop item (see Requirements). Launch the game once so the mods
   load, then close it.
2. Download [`SCX-v0.1.0.zip`](https://github.com/NordManF/SCX/releases) from
   Releases and extract it.
3. Close Scrap Mechanic.
4. Run `scx-setup.exe` (double-click) and choose `1`, or from a console:
   `scx-setup.exe --install`.
5. Wait for `SCX installed.` and start the game from Steam.

Verify: `scx-setup.exe --verify` → `Verification OK.`

Rollback: close the game, run `scx-setup.exe --uninstall` (the original mod
files are restored from the backup, SCX files are removed).

## What is inside

- **Lua computers** run inside `scx-host` (LuaJIT, sandbox, watchdog, time
  budget); the game is a thin RPC/command bridge.
- **Displays (mirror)**: 16 slots `SCXScreen_0..15` (1024×1024), primitives and
  text rasterized in Rust, RGB24 + base91 + RLE/bbox-delta transport, local
  bypass for the host player, partial GPU uploads (`D3D11_BOX`).
- **Native multidisplay** (span of 2+ displays): the canvas lives
  in Rust, `update()` blits slices into the physical displays; touch/hide/show
  are forwarded.
- **Camera**: colouring and drawing in Rust, ray build in the game, caches,
  internal resolution ≤96 rows, batched slices.
- **Commands/state**: batched void commands (`Terminal.send`,
  `Light.setColor`, `Display.hide/show/…`, `sc.setReg`, sound) and a delta
  state snapshot (tick/time/power/registers/displays+touch).
- **Mod data from disk**: fonts (isolated Lua state + cache),
  `examples.json`, language list; fast `json.lua`.
- **RPC objects**: Hologram objects (`getObject`) and Antenna
  (`NetworkPort.getAntenna()`) work through `$h` handles and proxy methods.
- **Extra host APIs**:
  - `sc.http.get(url, callback[, timeout_ms])` — asynchronous HTTP(S) GET via the
    host's WinHTTP (callback `(ok, status, body_or_err)`, up to 8 concurrent
    requests, timeout 1–60 s, 4 MB response limit);
  - `coroutine` (create/resume/yield/wrap/status) inside the LuaJIT sandbox;
  - `sc.net.send(channel, data)` / `sc.net.recv(channel)` — virtual LAN bus
    between computers of the same world (per-channel broadcast, the sender does
    not receive its own messages, queue up to 256 messages per channel);
  - `sc.fs.read/write/append/exists/isdir/mkdir/remove/list/flush` — multi-file
    tree on the Hard Drive (stored under the `__scx_fs` key of the drive blob;
    every mutation persists through `load`/`save`, other keys are preserved);
  - `sc.perf.mem_kb()/peak_kb()/reset_peak()/cpu_ms()` — Lua memory / CPU metrics;
  - `sc.font.register(name, fontTable)` — custom bitmap font in the
    `{fontWidth, fontHeight, charset, errorChar}` format; `display.drawSprite(x,
    y, w, h, pixels[, transparent])` — image blit (row-major color table);
    `display.drawJpeg(x, y, w, h, bytes[, transparent])` — JPEG decoding in the
    Rust host with scaled blit (`sc.http.get` bodies are binary-safe);
  - `sc.openUrl(url)` — open an http(s) URL in the system default browser on the
    PC running `scx-host` (ShellExecuteW);
  - `sc.player.play(urlOrId[, {display=..., speaker=..., x=1, y=1, w=..., h=..., volume=0..1, audio=..., audioDelay=...}])` /
    `sc.player.stop()` / `sc.player.status()` / `sc.player.setAudioDelay(sec)` /
    `sc.player.pause()` / `sc.player.resume()` / `sc.player.togglePause()` /
    `sc.player.isPaused()` / `sc.player.seek(sec)` / `sc.player.seekBy(dsec)` /
    `sc.player.setVolume(0..1)` / `sc.player.getVolume()` /
    `sc.player.getPosition()` / `sc.player.getDuration()` / `sc.player.getState()` —
    built-in media player: video is decoded on the host (`yt-dlp` + `ffmpeg`,
    downloaded automatically on first use into `%LOCALAPPDATA%\SCX\bin`) and
    written to the full display or a 1-based sub-rectangle `x, y, w, h` at
    30 fps (letterboxed) so Lua UI can live around the video.
    `opts.audio` modes:
    - `"speaker"` (default) — through the in-game `Speaker` (positional 3D
      effect from the speaker, heard by everyone in the world): the audio stream
      is analysed (pitch, loudness, rhythm) and synthesized as notes on
      `AUDIO0..9` instruments;
    - `"net"` — **real audio** (Opus 128 kbps): heard on the PC running
      `scx-host` (the world host), and in multiplayer — **by every player** via
      Steam P2P (each client plays the stream on its own sound card; Steam
      relay handles NAT; no IP/port setup). Effective volume is session `volume`
      × distance attenuation from the display (1.0 within 3 m → 0 beyond 32 m);
      in MP `volume` is synced to clients automatically, and seek/pause signal a
      stream restart (`PKT_RESTART`). `opts.audioDelay` (seconds) shifts client
      audio later for A/V sync (default automatic from game-network and Steam
      P2P latency; adjustable live via `sc.player.setAudioDelay(sec)`);
    - `"pc"` — real audio on the host PC only (no client streaming, same
      `volume` and distance fade from the display);
    - `"both"` — `pc` + `speaker`, `"none"` — silent.
- **YouTube library** [`samples/yt.lua`](samples/yt.lua) for the upcoming SC-OS
  browser: `yt.search(query, cb)` (parses `youtube.com/results`:
  id/title/channel/length/views), `yt.trending(cb)`, `yt.oembed(id, cb)`,
  `yt.fetchThumbnail(id, cb)` (JPEG cover), `yt.extractId(url)`,
  `yt.drawCard(...)`, `yt.watch(id, opts)` — plays inside the display (or a
  sub-rectangle `x, y, w, h`) via `sc.player`, `yt.play(id)` — opens in the
  system browser via `sc.openUrl`. Demo page:
  [`samples/yt_demo.lua`](samples/yt_demo.lua): loads the official
  `https://www.youtube.com/` page on startup (falling back to `trending now`
  when YouTube returns an empty feed nudge to HTTP clients), and renders a
  YouTube-style watch page when opening a video (16:9 player on the left,
  title/channel/progress bar/controls underneath, recommendations on the right
  or below on narrow displays; partial redraws outside the video rectangle).
  Keyboard: Home `0/h` home, `1–4` search presets, `w/s`/arrows select,
  `e`/Enter watch, `o/b` browser, `r` reload, `m` audio mode; Watch Space/`k`
  pause/resume, `←/→` (`j/l`) seek ∓5 s, `↑/↓` (`-/+`) volume ±10%, `n/p`
  next/prev video, `b`/Esc/BackSpace back, `q` stop, `m` audio mode, `[`/`]`
  client audio delay ∓0.1 s, `a` auto. Touch supports cards, filter chips,
  tap-video pause, progress-bar seek, control buttons and recommendations.
  Playback stops on computer power loss/reset/close.

- **Standalone libraries for SC-OS** (independent, include only what you need):
  - [`samples/https.lua`](samples/https.lua) — generic async HTTP(S) client over
    `sc.http`: `get/getText/getJson/cancel/encode/buildQuery` (binary-safe body,
    JSON parsing, timeouts);
  - [`samples/player.lua`](samples/player.lua) — generic media player over
    `sc.player`: `play/stop/status/isPlaying/isBusy/poll/checkTouchStop/drawLoading`;
    sources: YouTube id/URL, direct https video URL or a local file on the host PC;
  - [`samples/yt.lua`](samples/yt.lua) — YouTube layer on top (search, covers,
    oEmbed, `yt.watch`/`yt.play`).

Examples: [`samples/scx_extras_demo.lua`](samples/scx_extras_demo.lua)
(coroutines, metrics, fs, LAN, HTTP, custom font and sprite),
[`samples/yt_demo.lua`](samples/yt_demo.lua) (YouTube page with covers),
[`samples/youtube_demo.lua`](samples/youtube_demo.lua) (plain HTTP request) and
[`samples/badapple_512.lua`](samples/badapple_512.lua).

Details: [`docs/PROTOCOL.md`](docs/PROTOCOL.md).

## Repository layout

```
host/       scx-host.exe: Rust + LuaJIT, sandbox, displays, fonts, camera
plugin/     scxbridge.dll: D3D11/Lua IAT hooks, transport, mirror decoder (RLE/raw)
installer/  scx-setup.exe: overlay on top of the Workshop mod, backup, rollback, verify
mod-src/    SCX mod scripts: SCXVM.lua, SCXBridge.lua, SCX/json.lua, bus/transport
screen-src/ TGA/rend/json assets for SCXScreen_0..15
tools/      screen asset generator
samples/    examples and libraries (https.lua, player.lua, yt.lua, yt_demo.lua, scx_extras_demo.lua, youtube_demo.lua, badapple_512.lua)
docs/       protocol
patch_mod.py, sync_modules.py  — overlay and module preparation for the build
```

## Building from source

Requirements: Rust (cargo), Python 3, Scrap Mechanic + ScrapComputers installed
from the Workshop. The default Workshop mod path is
`D:\SteamLibrary\steamapps\workshop\content\387990\3269912087`; override it with
the `SCX_MOD_DIR` environment variable.

Not included in this repository (not redistributed): ScrapComputers modules,
copies of the original mod scripts and built binaries. Prepare them locally:

```powershell
# 1. ScrapComputers modules embedded into scx-host (host/src/lua/mods)
python sync_modules.py

# 2. Mod overlay (mod-build): patches Computer.lua, Display.lua, Camera.lua,
#    toolset, screen assets. Requires pristine (unpatched) mod files — if SCX
#    is already installed, run scx-setup.exe --uninstall first.
python patch_mod.py

# 3. Host and bridge
cargo build --manifest-path host/Cargo.toml --release
cargo build --manifest-path plugin/Cargo.toml --release

# 4. Installer assets
copy host\target\release\scx-host.exe installer\assets\scx-host.exe
copy plugin\target\release\scxbridge.dll installer\assets\scxbridge.dll
xcopy /E /I mod-build installer\assets\mod

# 5. Installer
cargo build --manifest-path installer\Cargo.toml --release
# output: installer\target\release\scx-setup.exe
```

## License and credits

- Distributed for non-commercial purposes under the **ScrapComputers
  Source-Available License (2025)** — full text in
  [`SCX-LICENSE.txt`](SCX-LICENSE.txt), changes listed in
  [`SCX-NOTICE.txt`](SCX-NOTICE.txt). All rights to the original ScrapComputers
  belong to the ScrapComputers Team.
- [Retrofit](https://github.com/Ribbonfire/Retrofit) (bundles SM-DLL-Injector)
  — loads `scxbridge.dll`; not part of this repository.
- Rust, [mlua](https://github.com/mlua-rs/mlua), LuaJIT.
