# SCX protocol v1 (draft, prototype)

Транспорт: TCP `127.0.0.1:8767` (порт настраивается, 8766 занят SC-Bridge).
Игра — клиент, `scx-host.exe` (Rust + LuaJIT) — сервер. Один коннект на
процесс игры (в мультиплеере у каждого игрока свой хост).

Кадр: `[u32 BE len][u8 type][payload]`

- type 1 — JSON (UTF-8): управление, события, RPC (компактные объекты).
- type 2 — BIN: блоки display-операций (см. ниже).
- type 3 — BLOB (резерв, сырые байты к предыдущему JSON).

## Вызовы в пределах тика (host-driven pump)

Игровой `server_onFixedUpdate` компьютера вызывает
`SCX.tickComputer(self)`:

1. Игра отправляет JSON `tick` (состояние: active/powered/reload/reset, dt).
2. Хост исполняет Lua-скрипт компьютера в LuaJIT (бюджет инструкций/мс),
   при необходимости шлёт игре `rpc` (синхронный вызов API компонента),
   получает `rpc_res` (игра исполняет реальный метод мода в том же тике).
3. Хост заканчивает тик кадром `tick_done` (JSON) + при наличии BIN-кадры
   с display-операциями.
4. Игра применяет: логи/чат/ошибки/display-операции (клиентам через сеть
   мода), обновляет sharedData.

Таймаут ожидания ответа на тик — 10 мс (select с таймаутом). При
таймауте/обрыве хост переподключается; компьютер помечается ошибкой
«SCX host unavailable» (fallback на локальную LuaVM — позже).

## Сообщения JSON

### hello / hello_ack
```json
игра -> хост: {"t":"hello","v":1,"pid":1234,"role":"server"}
хост -> игра: {"t":"hello_ack","v":1,"info":"scx-host 0.1.0"}
```

### comp_open — создать/пересоздать экземпляр компьютера
```json
игра -> хост: {"t":"comp_open","cid":1000,"flags":{"safe":true},
  "files":{"Main.lua":"print('hi')","lib/a.lua":"return 1"},
  "components":{
    "Displays":[{"id":2001,"props":{"width":256,"height":256,"scale":1.0,
                 "isAircraftDisplay":false,"panelOffset":0.115}}],
    "Terminals":[{"id":2002,"props":{}}],
    "Keyboards":[{"id":2003,"props":{}}],
    "InputRegisters":[],"OutputRegisters":[]
  }}
```
Ответ: `{"t":"comp_ok","cid":1000}` или `{"t":"comp_err","cid":1000,"e":"..."}`.

### comp_close
`{"t":"comp_close","cid":1000}` — уничтожить экземпляр и его сцену.

### comp_files — сохранение кода (пользователь сохранил в GUI)
`{"t":"comp_files","cid":1000,"files":{...}}` — заменить файлы; модульный
кэш сбрасывается при следующем reset (семантика onReload — в tick).

### tick
```json
игра -> хост: {"t":"tick","cid":1000,"powered":true,"active":true,
  "reset":false,"reload":false,"dt":0.025,"tick":123456}
```
Хост сам ведёт state machine (аналог Computer.lua):
- после `reset`/первого запуска: создать env, выполнить `/Main.lua`,
  вызвать `onLoad`;
- `active && !exception`: `onUpdate(dt)`;
- `!powered`: `onPowerLoss()` каждый тик;
- `reload`: `onReload()` затем teardown (onDestroy+reset), как в оригинале;
- `forceReset`: `onDestroy` + reset;
- исключение: `onError(msg)` один раз, компьютер останавливается.

### rpc / rpc_res — синхронный вызов API компонента (хост -> игра -> хост)
```json
хост -> игра: {"t":"rpc","rid":7,"cid":1000,"comp":"Terminals","id":2002,
               "m":"send","a":["hello"]}
игра -> хост: {"t":"rpc_res","rid":7,"ok":true,"r":null}
```
Игра вызывает реальный метод компонента мода (`dataList[comp][id][m]`),
сериализуя аргументы/результат (Color/Vec3 — как {"$c":[r,g,b,a]} и
{"$v":[x,y,z]}; таблицы/строки/числа/логические — JSON).

### tick_done
```json
хост -> игра: {"t":"tick_done","cid":1000,
  "state":"running|stopped|exception",
  "exc":"msg|", "logs":["..."], "chat":["..."], "alerts":[["text",5]],
  "ops":[{"did":2001,"bin":1}]}
```
За JSON следует по одному BIN-кадру на каждый элемент `ops` (в порядке).

## BIN display-операции (type 2)

Блок для одного дисплея `did`. Контейнер:
`[u32 did][u32 count]` затем `count` записей:

- `u8 op`: 1 = UPSERT, 2 = DELETE, 3 = CLEAR_ALL, 4 = BACKCOLOR
- UPSERT: `u32 effectId`, `u16 x`, `u16 y`, `u16 sx`, `u16 sy`, `u32 color`
  (1-базовые пиксельные координаты, sx/sy — размеры в пикселях,
  color = 0xRRGGBB; x/y/sx/sy упакованы).
- DELETE: `u32 effectId`.
- CLEAR_ALL: без данных (удалить все эффекты дисплея).
- BACKCOLOR: `u32 color` (цвет фона/backPanel).

Клиент игры хранит map `effectId -> эффект ShapeRenderablePixel` и
применяет операции минимальной работой (setScale/setOffsetPosition/
setParameter/start/stop/destroy), без циклов O(W*H).

## Инварианты
- Никаких busy-wait в игровом потоке: только select с таймаутом.
- Хост обязан ответить `tick_done` в пределах бюджета (<= ~5 мс на
  компьютер); бесконечные циклы режутся хуком LuaJIT.
- Порядок кадров в пределах одного тика: JSON tick_done последним.
