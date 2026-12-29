<p align="center"><img src="docs/icon.png" width="96" alt="Значок VSunu"></p>

<h1 align="center">VSunu</h1>

Каверы и новые треки на своей видеокарте, бесплатно и без облака. После первой загрузки интернет не нужен.

![Экран «Кавер»](docs/cover.png)

- **Кавер.** Перетаскиваешь песню, приложение снимает мелодию, аккорды и слова, их можно поправить. Отмечаешь стили, и песня исполняется заново в каждом из них.
- **С нуля.** Выбираешь стиль, пишешь слова или выключаешь вокал, получаешь трек.
- **Библиотека.** Готовые треки лежат обычными файлами, их можно сохранить в MP3, WAV или FLAC.

Музыку делает [ACE Music](https://acemusic.ai).

## Установка

Установщики лежат в [последнем релизе](https://github.com/MrGipso/VSunu/releases/latest).

**Windows 10 и 11.** Скачай `VSunu_0.5.0_x64-setup.exe` и запусти. У установщика нет платной подписи, поэтому Windows может предупредить о неизвестном издателе: «Подробнее», затем «Выполнить в любом случае».

**Ubuntu, Debian и похожие.** Скачай `VSunu_0.5.0_amd64.deb` и установи:

```bash
sudo apt install ./VSunu_0.5.0_amd64.deb
```

При первом запуске приложение покажет видеокарту и папку и скачает модели по кнопке, это 10,4 ГБ. Загрузку можно поставить на паузу и продолжить.

## Что нужно

- Windows 10 (1903 и новее) или 11 либо Linux
- Видеокарта с Vulkan. Проверено на RTX 5090 в Linux. Версия для Windows пока проверена только через Wine, карты AMD и карты с 8 ГБ не проверялись
- 10,4 ГБ на диске под модели
- В Linux `ffmpeg`, `libvulkan1`, `libgomp1`: установщик `.deb` ставит их сам. В Windows всё нужное уже внутри, WebView2 докачивается при установке, если его нет

Модели скачиваются с Hugging Face и сверяются по контрольной сумме.

| Для чего | Модель | Размер |
| --- | --- | --- |
| Музыка | ACE Music v1 Flash | 6,8 ГБ |
| Ноты для кавера | SheetSage2 | 2,7 ГБ |
| Слова песни | Whisper large-v3-turbo | 0,9 ГБ |

## Если уже есть ComfyUI

В настройках можно переключиться со встроенного движка на свой ComfyUI. Тогда появляются YuE2 и Gemma: название, слова и описание по одной фразе. Нужен свежий ComfyUI с узлами ACE Music Flash, YuE2 и `TextGenerateV2` и файлы в его папке `models`:

| Для чего | Файл |
| --- | --- |
| Музыка ACE Music | `checkpoints/ace_music_v1_flash_int8_convrot.safetensors` |
| Музыка YuE2 | `checkpoints/yue2_3b_int8_convrot.safetensors` |
| Название, слова, описание | `text_encoders/gemma4_e4b_it_fp8_scaled.safetensors` |
| Ноты для кавера | `audio_encoders/sheetsage2_bf16.safetensors` |
| Слова песни | папка `audio_encoders/openai_whisper-large-v3-turbo` |

Whisper здесь запускается через Python из окружения ComfyUI, поэтому в настройках должна быть указана команда запуска.

## Где что лежит

| | Linux | Windows |
| --- | --- | --- |
| Треки | `~/Музыка/VSunu` | `Музыка\VSunu` |
| Модели | `~/.local/share/local.vsunu.app/models` | `%LOCALAPPDATA%\local.vsunu.app\models` |
| Настройки | `~/.config/local.vsunu.app/settings.json` | `%APPDATA%\local.vsunu.app\settings.json` |
| Журналы | `~/.local/share/local.vsunu.app/logs` | `%LOCALAPPDATA%\local.vsunu.app\logs` |

Треки — обычные файлы, описания и снятые ноты рядом, в скрытой папке `.vsunu`. Папку моделей можно выбрать при первом запуске, папку треков — в настройках. Журналы: `engine.log` у встроенного движка, `comfyui.log` у ComfyUI, запущенного кнопкой «Запустить».

## Устройство

- `ui/` — окно без сборки: `index.html`, `styles.css`, `app.js`, первый запуск в `setup.js`, экран кавера в `cover.js`, стили музыки в `styles.json`
- `engine/linux/`, `engine/windows/` — готовые сборки [audio.cpp](https://github.com/0xShug0/audio.cpp) v0.9.9, файлы `…-ubuntu-x64-vulkan-portable` и `…-windows-x64-vulkan-portable` из выпуска на GitHub. В git не входят. Из них нужны `audiocpp_server`, библиотеки и `model_specs`, для Windows ещё `ffmpeg.exe`
- `tools/` — `build-linux.sh` собирает `.deb`, `build-windows.sh` собирает установщик для Windows на Linux, `ffmpeg-windows.sh` собирает для него маленький `ffmpeg.exe`
- `licenses/` — лицензии моделей и движка, попадают в установщик
- `workflows/` — графы ComfyUI в формате API и запрос к Gemma. Номера узлов менять нельзя: на них опираются `recipe.rs` и `app.rs`
- `src-tauri/src/`:
  - `app.rs` — очередь, `recipe.rs` — что просить у моделей, `score.rs` — ноты и слова
  - `local.rs` — встроенный движок, `models.rs` — загрузка моделей, `setup.rs` — первый запуск, `hear.rs` — слова со временем в строки и части песни
  - `system.rs` — всё, что в Linux и Windows делается по-разному
  - `comfy.rs` и `hear.py` — работа через ComfyUI
  - `library.rs` — треки, `audio.rs` — ffmpeg, `media_server.rs` — раздача звука окну

## Команды

```bash
./start-dev.sh                                   # запуск из исходников
cd src-tauri && cargo test                       # проверки
tools/build-linux.sh                             # установщик для Linux, из корня проекта
tools/build-windows.sh                           # установщик для Windows, тоже на Linux
```

Полный путь от песни до кавера на настоящем движке:

```bash
VSUNU_TRY_MODELS=папка VSUNU_TRY_SONG=песня.mp3 cargo test -- --ignored --nocapture
```

Переменная `VSUNU_MIRROR` заменяет адрес `https://huggingface.co`, если модели нужно брать с другого сервера.

## Лицензии

Код VSunu: [MIT](LICENSE). Модели в репозиторий и установщики не входят, у каждой свои условия:

- ACE Music v1 Flash: Community License Agreement, © 2026 TimeDomain, Inc. Для сервисов и приложений, созданных прежде всего для генерации музыки, раздел 4.3 требует отдельного письменного разрешения TimeDomain
- SheetSage2: CC BY-NC 4.0, некоммерческое использование
- YuE2: треки могут продавать только частные авторы, компаниям это запрещено
- Whisper: MIT, audio.cpp: Apache 2.0, FFmpeg и LAME в версии для Windows: LGPL, шрифт Onest: SIL OFL

Полные тексты лежат в папке `licenses/`.
