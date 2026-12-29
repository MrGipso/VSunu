"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const dialogs = window.__TAURI__.dialog;

const $ = (selector) => document.querySelector(selector);
const esc = (text) => String(text).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const svg = (paths) => `<svg viewBox="0 0 24 24" aria-hidden="true">${paths}</svg>`;
const icons = {
  play: svg('<path d="M7 4.5v15l12-7.5z"/>'),
  pause: svg('<path d="M7 5h3.6v14H7zM13.4 5H17v14h-3.6z"/>'),
  next: svg('<path d="M6 5l9 7-9 7zM18 5v14"/>'),
  prev: svg('<path d="M18 5l-9 7 9 7zM6 5v14"/>'),
  heart: svg('<path d="M12 20s-7.5-4.6-7.5-10A4.3 4.3 0 0 1 12 7.2 4.3 4.3 0 0 1 19.5 10c0 5.4-7.5 10-7.5 10z"/>'),
  plus: svg('<path d="M12 5v14M5 12h14"/>'),
  library: svg('<path d="M4 5v14M9 5v14M14 5l5.5 13.5"/>'),
  settings: svg('<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>'),
  save: svg('<path d="M12 4v11M7.500 11L12 15.500 16.500 11M5 20h14"/>'),
  pen: svg('<path d="M4 20l1-4L16 5l3 3L8 19z"/>'),
  trash: svg('<path d="M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13"/>'),
  cross: svg('<path d="M6 6l12 12M18 6L6 18"/>'),
  again: svg('<path d="M19 12a7 7 0 1 1-2-5M19 4v4h-4"/>'),
  note: svg('<path d="M9 18V6l10-2v12"/><circle cx="6.500" cy="18" r="2.500"/><circle cx="16.500" cy="16" r="2.500"/>'),
  cover: svg('<path d="M4 8h13l-3.500-3.500M20 16H7l3.500 3.500"/>'),
};
const ENGINES = { ace: "ACE Music", yue2: "YuE2" };
const FILTERS = {
  all: ["Все", () => true],
  fav: ["Избранное", (t) => t.fav],
  covers: ["Каверы", (t) => t.source],
  voice: ["С вокалом", (t) => t.lyrics],
  music: ["Без слов", (t) => t.engine && !t.lyrics],
  ace: ["ACE Music", (t) => t.engine === "ace"],
  yue2: ["YuE2", (t) => t.engine === "yue2"],
};
const AUDIO_TYPES = ["flac", "mp3", "wav", "ogg", "m4a"];
const FEED_LIMIT = 40;

const audio = $("#audio");
const state = {
  tracks: [], jobs: [], songs: [], styles: [], settings: {}, media: "", folder: "",
  current: null, playlist: [], view: "cover", filter: "all", find: "", status: null,
};
const form = Object.assign(
  { mode: "simple", style: "", engine: "both", duration: 120, count: 1, voice: false },
  JSON.parse(localStorage.getItem("form") || "{}"),
);

/* мелочи */
const clock = (seconds) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;
const plural = (n, one, few, many) => {
  if (n % 10 === 1 && n % 100 !== 11) return one;
  return n % 10 > 1 && n % 10 < 5 && (n % 100 < 10 || n % 100 > 20) ? few : many;
};
const trackById = (id) => state.tracks.find((track) => track.id === id);
const styleById = (id) => state.styles.find((style) => style.id === id);
const media = (path) => state.media + path.split("/").map(encodeURIComponent).join("/");
const emblem = (extra = "") => `<span class="pic"><svg viewBox="0 0 24 24" aria-hidden="true"><rect x="5.500" y="11.500" width="3" height="6.500" rx="1.500"/><rect x="10.500" y="6" width="3" height="12" rx="1.500"/><rect x="15.500" y="9.500" width="3" height="8.500" rx="1.500"/></svg>${extra}</span>`;
const facts = (track) => [track.style, track.bpm && `${track.bpm} BPM`, ENGINES[track.engine]].filter(Boolean).join(", ");

let toastTimer;
function toast(text) {
  $("#toast").textContent = text;
  $("#toast").classList.add("on");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => $("#toast").classList.remove("on"), 3200 + text.length * 25);
}
async function call(command, args) {
  try {
    return await invoke(command, args);
  } catch (error) {
    toast(String(error));
    return undefined;
  }
}

/* плеер */
function select(id, play, playlist) {
  const track = trackById(id);
  if (!track) return;
  if (playlist) state.playlist = playlist;
  if (state.current !== id) {
    state.current = id;
    audio.src = media(track.file);
    renderTrack();
  }
  if (play) {
    stopMelody();
    audio.play().catch(() => toast("Не удалось проиграть файл"));
  }
  if ("mediaSession" in navigator) navigator.mediaSession.metadata = new MediaMetadata({ title: track.title, artist: "VSunu", album: track.style });
}
function toggle() {
  if (!state.current) return;
  if (audio.paused) audio.play().catch(() => toast("Не удалось проиграть файл"));
  else audio.pause();
}
function skip(step, wrap = true) {
  const list = state.playlist.filter(trackById);
  const index = list.indexOf(state.current) + step;
  if (!list.length || (!wrap && index >= list.length)) return;
  select(list[(index + list.length) % list.length], true);
}
const length = () => (Number.isFinite(audio.duration) && audio.duration) || trackById(state.current)?.duration || 0;
function tick() {
  const total = length();
  const bars = $("#wave").children;
  const past = total ? (audio.currentTime / total) * bars.length : 0;
  for (let i = 0; i < bars.length; i++) bars[i].classList.toggle("past", i < past);
  $("#time").textContent = total ? `${clock(audio.currentTime)} / ${clock(total)}` : "";
  $("#wave").setAttribute("aria-valuemax", Math.round(total));
  $("#wave").setAttribute("aria-valuenow", Math.round(audio.currentTime));
  $("#wave").setAttribute("aria-valuetext", clock(audio.currentTime));
}
function seek(event) {
  const box = $("#wave").getBoundingClientRect();
  audio.currentTime = Math.min(0.995, Math.max(0, (event.clientX - box.left) / box.width)) * length();
  tick();
}

/* отрисовка */
function renderNav() {
  const items = [["cover", "Кавер", icons.cover], ["create", "С нуля", icons.plus], ["library", "Библиотека", icons.library]];
  $("#nav").innerHTML = items.map(([id, name, icon]) =>
    `<button data-view="${id}" ${id === state.view ? 'aria-current="page"' : ""} aria-label="${name}">${icon}<span>${name}</span>${id === "library" && state.tracks.length ? `<small>${state.tracks.length}</small>` : ""}</button>`).join("")
    + `<button data-act="settings" aria-label="Настройки">${icons.settings}<span>Настройки</span></button>`;
}
function renderHero() {
  const track = trackById(state.current);
  if (!track) {
    $("#hero").innerHTML = '<div class="first"><h1>Здесь зазвучит первый трек</h1><p>Опиши его одной фразой, выбери стиль и нажми «Создать».</p></div>';
    return;
  }
  const open = $("#hero details")?.open;
  const made = Boolean(track.engine);
  $("#hero").innerHTML = `<div class="hero"><h1>${esc(track.title)}</h1><p>${esc(facts(track))}</p><div class="acts">
    <button class="pill main" data-act="toggle">${audio.paused ? icons.play : icons.pause}${audio.paused ? "Слушать" : "Пауза"}</button>
    <button class="pill" data-cover="${track.id}">${icons.cover}Сделать кавер</button>
    ${made ? `<button class="pill" data-act="more">${icons.plus}Ещё вариант</button>` : ""}
    <button class="pill" data-act="export">${icons.save}Сохранить как</button>
    <button class="pill icon${track.fav ? " liked" : ""}" data-fav="${track.id}" aria-pressed="${track.fav}" aria-label="В избранное" title="В избранное">${icons.heart}</button>
    <button class="pill icon" data-act="rename" aria-label="Переименовать" title="Переименовать">${icons.pen}</button>
    <button class="pill icon" data-act="trash" aria-label="В корзину" title="В корзину">${icons.trash}</button></div></div>
    ${track.lyrics || track.caption ? `<details class="about"${open ? " open" : ""}><summary>${track.lyrics ? "Слова и описание" : "Описание"}</summary><section><div>
      ${track.lyrics.split(/\n\s*\n|\n(?=\[)/).filter((part) => part.trim()).map((part) => `<p>${esc(part.trim())}</p>`).join("")}</div>
      <p class="sound">${esc(track.caption)}</p>${made ? `<p class="sound">Seed ${track.seed}</p>` : ""}</section></details>` : ""}`;
}
function renderPlayer() {
  const track = trackById(state.current);
  $("footer").hidden = !track;
  $("#now").innerHTML = track ? `${emblem()}<div><h3>${esc(track.title)}</h3><p>${esc(track.style)}</p></div>` : "";
  $("#ctl").innerHTML = `<button class="ib" data-act="prev" aria-label="Предыдущий">${icons.prev}</button>
    <button class="big" data-act="toggle" aria-label="${audio.paused ? "Слушать" : "Пауза"}">${audio.paused ? icons.play : icons.pause}</button>
    <button class="ib" data-act="next" aria-label="Следующий">${icons.next}</button>`;
  $("#wave").innerHTML = (track?.peaks || []).map((peak) => `<i style="height:${peak}%"></i>`).join("");
  tick();
}
function dayName(time) {
  const day = (date) => new Date(date.getFullYear(), date.getMonth(), date.getDate());
  const ago = Math.round((day(new Date()) - day(new Date(time))) / 864e5);
  if (ago <= 0) return "Сегодня";
  if (ago === 1) return "Вчера";
  return new Date(time).toLocaleDateString("ru", { day: "numeric", month: "long" });
}
function row(track, actions = "") {
  const on = track.id === state.current;
  return `<div class="tr${on ? " on" : ""}">${emblem(`<span class="cue">${on && !audio.paused ? icons.pause : icons.play}</span>`)}
    <div><h3>${esc(track.title)}</h3><p>${esc(facts(track))}</p></div><time>${clock(track.duration)}</time>
    <button class="hit" data-play="${track.id}" aria-label="Слушать: ${esc(track.title)}"></button>
    <span class="tail">${actions}<button class="ib" data-fav="${track.id}" aria-pressed="${track.fav}" aria-label="В избранное" title="В избранное">${icons.heart}</button></span></div>`;
}
const coverButton = (track) => `<button class="ib" data-cover="${track.id}" aria-label="Сделать кавер" title="Сделать кавер">${icons.cover}</button>`;
function byDays(tracks) {
  let day = "";
  return tracks.map((track) => {
    const name = dayName(track.created);
    const title = name === day ? "" : `<h2 class="day">${name}</h2>`;
    day = name;
    return title + row(track, coverButton(track));
  }).join("");
}
function renderFeed() {
  const more = state.tracks.length > FEED_LIMIT ? '<p class="empty"><button class="pill" data-view="library">Все треки в библиотеке</button></p>' : "";
  $("#feed").innerHTML = byDays(state.tracks.slice(0, FEED_LIMIT)) + more;
}
function jobRow(job) {
  const actions = job.error
    ? `<button class="ib" data-retry="${job.id}" aria-label="Повторить" title="Повторить">${icons.again}</button>`
    : `<time>${job.running && job.progress ? `${Math.round(job.progress * 100)}%` : ""}</time>`;
  return `<div class="tr job${job.error ? " failed" : ""}"><span class="pic" style="--p:${job.progress}"></span>
    <div><h3>${esc(job.title)}</h3><p class="${job.error ? "bad" : ""}">${esc(job.error || `${job.stage}, ${job.style}, ${ENGINES[job.engine]}`)}</p></div>${actions}
    <button class="ib" data-cancel="${job.id}" aria-label="${job.error ? "Убрать" : "Отменить"}" title="${job.error ? "Убрать" : "Отменить"}">${icons.cross}</button></div>`;
}
function renderJobs() {
  $("#jobs").innerHTML = state.jobs.map(jobRow).join("");
  renderCovers();
}
const matching = () => {
  const words = state.find.toLowerCase();
  return state.tracks.filter((t) => FILTERS[state.filter][1](t) && `${t.title} ${t.style} ${t.lyrics} ${t.idea}`.toLowerCase().includes(words));
};
function renderLibrary() {
  $("#filters").innerHTML = Object.entries(FILTERS).map(([id, [name]]) => `<button class="pill" data-filter="${id}" aria-pressed="${id === state.filter}">${name}</button>`).join("");
  if (state.view !== "library") return;
  $("#grid").innerHTML = byDays(matching())
    || `<p class="empty">${state.tracks.length ? "Ничего не нашлось. Измени поиск или выбери «Все»." : "Пока пусто. Добавь песню или создай трек с нуля."}</p>`;
}
function renderTrack() {
  renderHero();
  renderPlayer();
  renderFeed();
  renderLibrary();
  renderCovers();
}
function show(view) {
  state.view = view;
  for (const section of document.querySelectorAll(".view")) section.classList.toggle("on", section.id === view);
  $("main").scrollTop = 0;
  renderNav();
  renderLibrary();
  renderStatus();
}

/* форма */
const builtin = () => Boolean(state.settings.builtin);
const chosenEngines = (engine) => (builtin() ? ["ace"] : engine === "both" ? ["ace", "yue2"] : [engine]);
const engines = () => chosenEngines(form.engine);
const YUE2_TERMS = "Треки YuE2 могут продавать только частные авторы, компаниям это запрещено.";
function renderForm() {
  localStorage.setItem("form", JSON.stringify(form));
  for (const name of ["mode", "engine", "duration"]) {
    for (const button of $(`#${name}`).children) button.ariaPressed = String(button.dataset.value === String(form[name]));
  }
  $("#form").classList.toggle("is-full", form.mode === "full");
  $("#lyricsRow").hidden = !form.voice || !(builtin() || form.mode === "full");
  $("#lyrics").placeholder = builtin() ? "[Verse 1]\nСлова куплета\n\n[Chorus]\nСлова припева" : "[Verse 1]\nПусто: слова напишутся по идее";
  $("#engineRow").hidden = $("#fill").hidden = builtin();
  $("#voice").ariaChecked = String(form.voice);
  $("#count").textContent = form.count;
  for (const button of $("#styles").children) button.ariaPressed = String(button.dataset.style === form.style);
  const total = form.count * engines().length;
  $("#go").textContent = `Создать ${total} ${plural(total, "трек", "трека", "треков")}`;
  const absent = engines().flatMap((engine) => state.status?.missing?.[engine] || []);
  $("#engineHint").classList.toggle("bad", absent.length > 0);
  $("#engineHint").textContent = absent.length
    ? `В ComfyUI нет файла ${absent.join(", ")}`
    : engines().includes("yue2") ? YUE2_TERMS : "";
  $("#go").disabled = absent.length > 0;
}
function renderStyles() {
  $("#styles").innerHTML = '<button type="button" data-style="">По идее</button>' + state.styles.map((style) => `<button type="button" data-style="${style.id}">${esc(style.name)}</button>`).join("");
  $("#coverStyles").innerHTML = state.styles.map((style) => `<button type="button" data-pick="${style.id}">${esc(style.name)}</button>`).join("");
}
function request() {
  const full = form.mode === "full";
  const text = (id) => (full || (id === "lyrics" && builtin()) ? $(`#${id}`).value.trim() : "");
  const number = (id) => (full && $(`#${id}`).value !== "" ? Math.max(0, Math.round(Number($(`#${id}`).value))) : null);
  return {
    idea: $("#idea").value.trim(), style: form.style, engines: engines(), count: form.count, instrumental: !form.voice, duration: Number(form.duration),
    title: text("title"), caption: text("caption"), lyrics: text("lyrics"), key: text("key"), bpm: number("bpm"), seed: number("seed"),
  };
}
async function submit(event) {
  event.preventDefault();
  const wanted = request();
  if (!wanted.idea && !wanted.style && !wanted.caption) {
    toast("Напиши, о чём трек, или выбери стиль");
    $("#idea").focus();
    return;
  }
  if (builtin() && form.voice && !wanted.lyrics) {
    toast("Впиши слова песни или выключи вокал");
    $("#lyrics").focus();
    return;
  }
  await call("create", { request: wanted });
}
async function fill() {
  $("#fill").disabled = true;
  $("#fill").textContent = "Придумывает…";
  const brief = await call("write_brief", { request: { ...request(), title: "", caption: "", lyrics: "", key: "", bpm: null } });
  for (const id of ["title", "caption", "lyrics", "key", "bpm"]) if (brief) $(`#${id}`).value = brief[id] || "";
  $("#fill").disabled = false;
  $("#fill").textContent = "Заполнить по идее";
}

/* движок */
const gigabytes = (bytes) => (bytes / 2 ** 30).toLocaleString("ru", { maximumFractionDigits: 1 });
function renderStatus() {
  const s = state.status;
  if (s?.builtin) {
    const busy = setup.view?.busy;
    const done = setup.step?.done ?? setup.view?.present ?? 0;
    $("#status").innerHTML = s.gpu ? `<span>${esc(s.gpu.name)}, ${Math.round(s.gpu.total / 2 ** 30)} ГБ</span>` : "<span>Видеокарта не найдена</span>";
    $("#offline").hidden = s.online || state.view === "setup";
    const text = busy ? `Модели скачиваются: ${disk(done)} из ${disk(setup.view.total)} ГБ. Песню можно выбрать уже сейчас.` : "Чтобы делать музыку, нужно один раз скачать модели.";
    const html = `<span>${esc(text)}</span><button data-view="setup">${busy ? "Показать" : "Скачать"}</button>`;
    if ($("#offline").innerHTML !== html) $("#offline").innerHTML = html;
    return;
  }
  const used = s?.online ? s.total - s.free : 0;
  $("#status").innerHTML = s?.online
    ? `<span>ComfyUI на связи</span><div class="bar"><i style="width:${(100 * used) / s.total}%"></i></div><span>${esc(s.gpu)}, занято ${gigabytes(used)} из ${gigabytes(s.total)} ГБ</span>`
    : `<span>${s?.starting ? "ComfyUI запускается" : "ComfyUI не запущен"}</span>`;
  $("#offline").hidden = !s || s.online;
  if (!s || s.online) return;
  const text = s.starting ? "ComfyUI запускается, это займёт до минуты. Треки можно ставить в очередь уже сейчас."
    : s.failed ? `ComfyUI закрылся при запуске. Причина в журнале: ${s.log}` : "ComfyUI не запущен. Без него треки подождут в очереди.";
  const html = `<span>${esc(text)}</span>${s.starting ? "" : `<button data-act="${state.settings.comfy_command ? "start" : "settings"}">${state.settings.comfy_command ? "Запустить" : "Настроить"}</button>`}`;
  if ($("#offline").innerHTML !== html) $("#offline").innerHTML = html;
}
async function pollStatus() {
  const failed = state.status?.failed;
  const status = await invoke("status").catch(() => null);
  if (status) {
    // «закрылся при запуске» приходит один раз, держим его до следующей попытки
    state.status = !status.online && !status.starting && failed ? { ...status, failed } : status;
    renderStatus();
    renderForm();
    renderCoverForm();
  }
}

/* действия */
const actions = {
  toggle,
  prev: () => (audio.currentTime > 4 ? (audio.currentTime = 0) : skip(-1)),
  next: () => skip(1),
  more: () => call("more_like", { id: state.current }),
  folder: () => call("open_folder"),
  async start() {
    state.status.failed = false;
    await call("start_comfy");
    pollStatus();
  },
  settings() {
    renderBackend(builtin());
    $("#modelsFolder").textContent = setup.view?.folder || "";
    $("#url").value = state.settings.comfy_url;
    $("#command").value = state.settings.comfy_command;
    $("#folder").textContent = state.folder;
    $("#settingsError").textContent = "";
    $("#settings").showModal();
  },
  rename() {
    $("#newTitle").value = trackById(state.current).title;
    $("#renaming").showModal();
    $("#newTitle").select();
  },
  async trash() {
    const id = state.current;
    const track = trackById(id);
    const index = state.tracks.indexOf(track);
    if ((await call("trash", { id })) === undefined) return;
    state.tracks = state.tracks.filter((other) => other.id !== id);
    audio.pause();
    audio.removeAttribute("src");
    state.current = null;
    const next = state.tracks[Math.min(index, state.tracks.length - 1)];
    if (next) select(next.id, false);
    else renderTrack();
    renderNav();
    toast(`«${track.title}» в корзине`);
  },
  async export() {
    const track = trackById(state.current);
    const path = await dialogs.save({ title: "Сохранить трек", defaultPath: `${track.title.replace(/[\\/:*?"<>|]/g, " ")}.mp3`, filters: [{ name: "Звук", extensions: ["mp3", "wav", "flac"] }] });
    if (path && (await call("export", { id: track.id, path })) !== undefined) toast(`Сохранено: ${path.split(/[\\/]/).pop()}`);
  },
};
let wantBuiltin = true;
function renderBackend(value) {
  wantBuiltin = value;
  for (const button of $("#backend").children) button.ariaPressed = String((button.dataset.value === "builtin") === value);
  $("#backendHint").textContent = value ? "Работает сам, ставить ничего не нужно." : "Нужен свой ComfyUI. С ним есть YuE2, а Gemma пишет слова и названия.";
  for (const row of document.querySelectorAll(".onlyBuiltin")) row.hidden = !value;
  for (const row of document.querySelectorAll(".onlyComfy")) row.hidden = value;
}
async function addFiles(paths) {
  const added = await call("import", { paths });
  if (added?.length) toast(`Добавлено: ${added.length} ${plural(added.length, "трек", "трека", "треков")}`);
}

document.addEventListener("click", async (event) => {
  const button = event.target.closest("button");
  if (!button) return;
  const data = button.dataset;
  if (data.link) call("open_link", { name: data.link });
  else if (data.act) actions[data.act]();
  else if (data.view) show(data.view);
  else if (data.play) {
    const list = state.view === "library" ? matching() : state.tracks;
    if (data.play === state.current) toggle();
    else select(data.play, true, list.map((track) => track.id));
  } else if (data.fav) {
    const track = await call("set_fav", { id: data.fav, fav: !trackById(data.fav).fav });
    if (track) onTrack(track);
  } else if (data.cover) openCover(data.cover);
  else if (data.cancel) call("cancel", { id: data.cancel });
  else if (data.retry) call("retry", { id: data.retry });
  else if (data.filter) { state.filter = data.filter; renderLibrary(); }
  else if ("style" in data) { form.style = data.style; renderForm(); }
});
for (const name of ["mode", "engine", "duration"]) {
  $(`#${name}`).addEventListener("click", (event) => {
    const button = event.target.closest("button");
    if (button) { form[name] = button.dataset.value; renderForm(); }
  });
}
$("#voice").onclick = () => { form.voice = !form.voice; renderForm(); };
$("#less").onclick = () => { form.count = Math.max(1, form.count - 1); renderForm(); };
$("#more").onclick = () => { form.count = Math.min(8, form.count + 1); renderForm(); };
$("#fill").onclick = fill;
$("#form").onsubmit = submit;
$("#find").oninput = (event) => { state.find = event.target.value; renderLibrary(); };
$("#import").onclick = async () => {
  const paths = await dialogs.open({ title: "Добавить треки", multiple: true, filters: [{ name: "Звук", extensions: AUDIO_TYPES }] });
  if (paths?.length) addFiles(paths);
};
$("#backend").onclick = (event) => {
  const button = event.target.closest("button");
  if (button) renderBackend(button.dataset.value === "builtin");
};
$("#openSetup").onclick = () => { $("#settings").close(); loadSetup(); show("setup"); };
$("#chooseMusic").onclick = async () => {
  const path = await dialogs.open({ title: "Папка для треков", directory: true });
  if (!path || path === state.folder) return;
  const count = state.tracks.length;
  const take = count > 0 && await dialogs.ask(`Скопировать туда ${count} ${plural(count, "трек", "трека", "треков")} из прежней папки? В ней всё останется как есть.`, { title: "VSunu", okLabel: "Скопировать", cancelLabel: "Начать с пустой" });
  $("#chooseMusic").disabled = true;
  try {
    state.settings = await invoke("choose_music", { path, take });
    location.reload();
  } catch (error) {
    $("#settingsError").textContent = String(error);
  }
  $("#chooseMusic").disabled = false;
};
$("#saveSettings").onclick = async (event) => {
  event.preventDefault();
  try {
    state.settings = await invoke("save_settings", { settings: { ...state.settings, builtin: wantBuiltin, comfy_url: $("#url").value, comfy_command: $("#command").value } });
    $("#settings").close();
    renderForm();
    renderCoverScreen();
    await loadSetup();
    pollStatus();
  } catch (error) {
    $("#settingsError").textContent = String(error);
  }
};
$("#saveTitle").onclick = async (event) => {
  event.preventDefault();
  const position = audio.currentTime;
  const playing = !audio.paused;
  const track = await call("rename", { id: state.current, title: $("#newTitle").value });
  if (!track) return;
  $("#renaming").close();
  onTrack(track);
  // файл переименован, плееру нужен новый адрес
  audio.src = media(track.file);
  audio.currentTime = position;
  if (playing) audio.play();
};

$("#wave").onpointerdown = (event) => { seek(event); $("#wave").setPointerCapture(event.pointerId); $("#wave").onpointermove = seek; };
$("#wave").onpointerup = $("#wave").onpointercancel = () => { $("#wave").onpointermove = null; };
$("#wave").onkeydown = (event) => {
  const step = { ArrowRight: 5, ArrowLeft: -5 }[event.key];
  if (step) audio.currentTime = Math.min(length(), Math.max(0, audio.currentTime + step));
};
$("#volume").value = audio.volume = Number(localStorage.getItem("volume") ?? 0.9);
$("#volume").oninput = (event) => { audio.volume = event.target.value; localStorage.setItem("volume", event.target.value); };
audio.ontimeupdate = tick;
audio.onloadedmetadata = tick;
audio.onended = () => skip(1, false);
audio.onplay = audio.onpause = () => { renderHero(); renderPlayer(); renderFeed(); renderLibrary(); renderCovers(); };
document.addEventListener("keydown", (event) => {
  if (event.code !== "Space" || event.target.closest("textarea, input, button, summary, dialog")) return;
  event.preventDefault();
  toggle();
});
if ("mediaSession" in navigator) {
  const keys = { play: toggle, pause: toggle, previoustrack: actions.prev, nexttrack: actions.next };
  for (const [name, action] of Object.entries(keys)) navigator.mediaSession.setActionHandler(name, action);
}

/* события из приложения */
function onTrack(track) {
  const index = state.tracks.findIndex((other) => other.id === track.id);
  if (index >= 0) state.tracks[index] = track;
  else {
    state.tracks.unshift(track);
    if (track.engine) toast(`Готово: ${track.title}`);
    // новый трек сразу на виду, если сейчас ничего не слушают
    if (audio.paused && !audio.currentTime) select(track.id, false, state.tracks.map((other) => other.id));
  }
  renderTrack();
  renderNav();
}
listen("track", (event) => onTrack(event.payload));
listen("queue", (event) => {
  Object.assign(state, event.payload);
  renderJobs();
  renderListening();
});
listen("notice", (event) => toast(event.payload));
listen("tauri://drag-drop", (event) => {
  const paths = event.payload.paths || [];
  // одна песня на главном экране — это заявка на кавер
  if (paths.length === 1 && state.view === "cover") coverFromFile(paths[0]);
  else if (paths.length) addFiles(paths);
});
