"use strict";
/* Экран «Кавер»: песня, её ноты со словами и список стилей. Общие вещи лежат в app.js. */

const PART_NAMES = { intro: "Вступление", verse: "Куплет", chorus: "Припев", "pre-chorus": "Распевка", bridge: "Бридж", interlude: "Проигрыш", inst: "Проигрыш", instrumental: "Проигрыш", solo: "Соло", outro: "Концовка" };
const CYRILLIC = "аеёиоуыэюяіїє";
const LATIN = "aeiouyáéíóúàèìòùäöüâêîôû";
/* «поз-дний»: из нескольких согласных подряд первая остаётся в прошлом слоге */
const SYLLABLE = new RegExp(`[^${CYRILLIC}${LATIN}]*(?:[${CYRILLIC}]|[${LATIN}]+)(?:[^${CYRILLIC}${LATIN}]+$|[^${CYRILLIC}${LATIN}][ьъ]?(?=[^${CYRILLIC}${LATIN}]))?`, "gi");
const NOTE_NAMES = ["до", "до♯", "ре", "ре♯", "ми", "фа", "фа♯", "соль", "соль♯", "ля", "ля♯", "си"];
const COVERS_SHOWN = 6;
const STAFF = { top: 20, height: 52 };

const coverForm = Object.assign(
  { styles: [], custom: "", voice: "style", tempo: "style", engine: "ace", count: 1 },
  JSON.parse(localStorage.getItem("coverForm") || "{}"),
);
/* id и song меняются вместе; note — выбранная нота [часть, такт, номер] */
const cover = { id: null, song: null, error: "", note: null, all: false };

/* песня */
const heldOver = (bars, b, n) => {
  const before = b > 0 && n === 0 ? bars[b - 1].voice.at(-1) : null;
  return Boolean(before?.tie && bars[b].voice[0].at === 0 && before.pitch === bars[b].voice[0].pitch);
};
const sungNotes = (part) => part.bars.reduce((sum, bar, b) => sum + bar.voice.filter((_, n) => !heldOver(part.bars, b, n)).length, 0);
/* слово без гласной («в», «с») поётся вместе со следующим */
function syllables(text) {
  const found = [];
  let before = "";
  for (const word of text.split(/[\s—–-]+/).filter(Boolean)) {
    const pieces = word.match(SYLLABLE);
    if (!pieces) { before += `${word} `; continue; }
    pieces[0] = before + pieces[0];
    before = "";
    found.push(...pieces);
  }
  return found;
}
const partName = (index) => {
  const kind = cover.song.parts[index].kind;
  const same = cover.song.parts.map((part, i) => (part.kind === kind ? i : -1)).filter((i) => i >= 0);
  const name = PART_NAMES[kind] || "Часть";
  return same.length > 1 ? `${name} ${same.indexOf(index) + 1}` : name;
};
const keyName = (key) => {
  const names = { C: "до", D: "ре", E: "ми", F: "фа", G: "соль", A: "ля", B: "си" };
  return `${names[key[0]]}${key.includes("#") ? "-диез" : key.slice(1).includes("b") ? "-бемоль" : ""} ${key.endsWith("m") ? "минор" : "мажор"}`;
};
const hasVoice = () => cover.song.parts.some((part) => sungNotes(part) > 0);
const hasWords = () => cover.song.parts.some((part) => part.on && part.words.trim());

let saveTimer;
function saveSong() {
  const { id, song } = cover;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => call("save_song", { id, song }), 500);
}
function setSong(song) {
  Object.assign(cover, { song, error: "", note: null });
  renderCoverScreen();
}
async function openCover(id) {
  stopMelody();
  Object.assign(cover, { id, song: null, error: "", note: null, all: false });
  localStorage.setItem("coverSong", id);
  show("cover");
  renderCoverScreen();
  try {
    const song = await invoke("open_song", { id });
    if (song && cover.id === id) setSong(song);
  } catch (error) {
    cover.error = String(error);
    renderCoverScreen();
  }
}
function closeSong() {
  stopMelody();
  if (cover.id && !cover.song) call("stop_listening", { id: cover.id });
  Object.assign(cover, { id: null, song: null, error: "", note: null });
  localStorage.removeItem("coverSong");
  renderCoverScreen();
}
async function coverFromFile(path) {
  const added = await call("import", { paths: [path] });
  if (added?.length) openCover(added[0]);
}
function startCover() {
  const last = localStorage.getItem("coverSong");
  if (last && trackById(last)) openCover(last);
  else renderCoverScreen();
}

/* мелодия простым синтезатором */
const synth = { context: null, output: null, part: null, timer: 0 };
const pitchHz = (pitch) => 440 * 2 ** ((pitch - 69) / 12);
function beep(from, length, pitch) {
  const tone = synth.context.createOscillator();
  const level = synth.context.createGain();
  tone.type = "triangle";
  tone.frequency.value = pitchHz(pitch);
  level.gain.setValueAtTime(0, from);
  level.gain.linearRampToValueAtTime(0.5, from + 0.015);
  level.gain.setTargetAtTime(0, from + Math.max(0.05, length - 0.05), 0.03);
  tone.connect(level).connect(synth.output);
  tone.start(from);
  tone.stop(from + length + 0.2);
}
function openSynth() {
  synth.context ??= new AudioContext();
  synth.context.resume();
  synth.output = synth.context.createGain();
  synth.output.gain.value = audio.volume;
  synth.output.connect(synth.context.destination);
}
function stopMelody() {
  clearTimeout(synth.timer);
  synth.output?.disconnect();
  synth.output = null;
  const part = synth.part;
  synth.part = null;
  if (part !== null && cover.song) renderPart(part);
}
function playMelody(index) {
  const same = synth.part === index;
  stopMelody();
  if (same) return;
  audio.pause();
  openSynth();
  const { song } = cover;
  const second = 240 / (song.bpm * song.unit);
  const from = synth.context.currentTime + 0.08;
  const bars = song.parts[index].bars;
  bars.forEach((bar, b) => (bar.voice.length ? bar.voice : bar.lead).forEach((note) => beep(from + (b * song.size + note.at) * second, note.len * second, note.pitch)));
  synth.part = index;
  synth.timer = setTimeout(stopMelody, (bars.length * song.size * second + 0.4) * 1000);
  renderPart(index);
}
function playFrom(index) {
  stopMelody();
  const { start } = cover.song.parts[index].bars[0];
  const jump = () => { audio.currentTime = start; };
  if (state.current === cover.id && audio.readyState > 0) jump();
  else audio.addEventListener("loadedmetadata", jump, { once: true });
  select(cover.id, true, [cover.id]);
}

/* отрисовка */
function renderSource() {
  const track = trackById(cover.id);
  if (!track) {
    $("#source").innerHTML = `<div class="drop"><h1>Перетащи сюда песню</h1><p>Приложение снимет с неё мелодию и слова, а потом споёт её заново в тех стилях, которые ты отметишь.</p>
      <div class="acts"><button class="pill main" data-song="file">Выбрать файл</button><button class="pill" data-view="library">Взять из библиотеки</button></div></div>`;
    return;
  }
  const { song } = cover;
  const about = [clock(track.duration), song && keyName(song.key), song && `${song.bpm} BPM`].filter(Boolean).join(", ");
  const playing = state.current === track.id && !audio.paused;
  $("#source").innerHTML = `<div class="source"><div><h1>${esc(track.title)}</h1><p>${esc(about)}</p></div><div class="acts">
    <button class="pill" data-play="${track.id}">${playing ? icons.pause : icons.play}${playing ? "Пауза" : "Слушать песню"}</button><button class="pill" data-song="close">Другая песня</button></div></div>`;
}
function renderCovers() {
  const jobs = state.jobs.filter((job) => job.source_id && job.source_id === cover.id);
  $("#coverJobs").innerHTML = jobs.map(jobRow).join("");
  const made = state.tracks.filter((track) => track.source_id && track.source_id === cover.id);
  const shown = cover.all ? made : made.slice(0, COVERS_SHOWN);
  const more = made.length > shown.length ? `<p class="more"><button class="pill" data-song="all">Показать все ${made.length}</button></p>` : "";
  $("#covers").innerHTML = made.length ? `<div class="sub"><h2>Готовые каверы</h2></div>${shown.map((track) => row(track)).join("")}${more}` : "";
  renderSource();
}
function renderListening() {
  if (cover.id && !cover.song) renderNotes();
}
function barHtml(index, b, range, texts) {
  const { size } = cover.song;
  const part = cover.song.parts[index];
  const bar = part.bars[b];
  const x = (at) => `${(100 * at) / size}%`;
  const y = (pitch) => STAFF.top + ((range.high - pitch) / Math.max(1, range.high - range.low)) * STAFF.height;
  const fold = (pitch) => {
    while (pitch > range.high && pitch - 12 >= range.low) pitch -= 12;
    while (pitch < range.low && pitch + 12 <= range.high) pitch += 12;
    return Math.min(range.high, Math.max(range.low, pitch));
  };
  const box = (note, pitch) => `left:calc(${x(note.at)} + 1px);width:calc(${x(note.len)} - 2px);top:${y(pitch)}px`;
  const lead = bar.lead.map((note) => `<i class="nt lead" style="${box(note, fold(note.pitch))}"></i>`).join("");
  const voice = bar.voice.map((note, n) => {
    const held = heldOver(part.bars, b, n);
    const text = held ? "" : texts.shift();
    const chosen = String(cover.note) === String([index, b, n]);
    return `<button type="button" class="nt${text === undefined ? " mute" : ""}" data-note="${index},${b},${n}" aria-pressed="${chosen}" aria-label="${NOTE_NAMES[note.pitch % 12]}" style="${box(note, note.pitch)}"></button>${text ? `<u style="left:calc(${x(note.at)} + 2px)">${esc(text)}</u>` : ""}`;
  }).join("");
  return `<div class="bar">${bar.chords.map(([at, name]) => `<em style="left:calc(${x(at)} + 4px)">${esc(name)}</em>`).join("")}${lead}${voice}</div>`;
}
function rollHtml(index) {
  const line = hasVoice() ? "voice" : "lead";
  const pitches = cover.song.parts.flatMap((part) => part.bars.flatMap((bar) => bar[line].map((note) => note.pitch)));
  const range = { low: Math.min(...pitches) - 1, high: Math.max(...pitches) + 1 };
  const texts = syllables(cover.song.parts[index].words);
  const bars = cover.song.parts[index].bars.map((_, b) => barHtml(index, b, range, texts));
  const lines = [];
  for (let from = 0; from < bars.length; from += 4) lines.push(`<div class="staff">${bars.slice(from, from + 4).join("")}</div>`);
  return lines.join("");
}
function fitText(part) {
  const notes = sungNotes(part);
  const count = syllables(part.words).length;
  if (!notes) return ["голоса нет, играют инструменты", false];
  if (!count) return [hasWords() ? "слов нет, мелодию сыграет инструмент" : `${notes} ${plural(notes, "нота", "ноты", "нот")}, слов нет`, false];
  const text = `${count} ${plural(count, "слог", "слога", "слогов")} на ${notes} ${plural(notes, "ноту", "ноты", "нот")}`;
  return [text, Math.abs(count - notes) > Math.max(2, notes * 0.25)];
}
function headHtml(index) {
  const part = cover.song.parts[index];
  const [fit, bad] = fitText(part);
  const chosen = cover.note?.[0] === index ? part.bars[cover.note[1]].voice[cover.note[2]] : null;
  const fix = chosen
    ? `<span class="fix">Нота ${NOTE_NAMES[chosen.pitch % 12]}<button type="button" class="pill" data-fix="1">Выше</button><button type="button" class="pill" data-fix="-1">Ниже</button><button type="button" class="pill" data-fix="0">Убрать</button></span>`
    : "";
  return `<h3>${partName(index)}</h3>${fix}<span class="fit${bad ? " bad" : ""}">${fit}</span>
    <button type="button" class="ib" data-from="${index}" aria-label="Слушать это место в песне" title="Слушать это место в песне">${icons.play}</button>
    <button type="button" class="ib" data-melody="${index}" aria-pressed="${synth.part === index}" aria-label="Сыграть мелодию" title="Сыграть мелодию">${icons.note}</button>
    <button type="button" class="sw" role="switch" data-part="${index}" aria-checked="${part.on}" aria-label="Взять в кавер: ${partName(index)}" title="Взять в кавер"></button>`;
}
/* поле со словами не пересоздаётся, чтобы не терять курсор */
function renderPart(index) {
  const box = $("#notes").querySelector(`[data-box="${index}"]`);
  if (!box) return;
  box.classList.toggle("off", !cover.song.parts[index].on);
  box.querySelector("header").innerHTML = headHtml(index);
  const roll = box.querySelector(".roll");
  const left = roll.scrollLeft;
  roll.innerHTML = rollHtml(index);
  roll.scrollLeft = left;
}
function renderNotes() {
  const target = $("#notes");
  if (!cover.id) target.innerHTML = "";
  else if (cover.error) target.innerHTML = `<div class="wait"><div><h3>Не получилось снять мелодию</h3><p>${esc(cover.error)}</p></div><button class="pill" data-song="again">Повторить</button></div>`;
  else if (!cover.song) {
    const stage = state.songs.find((song) => song.id === cover.id)?.stage || "Открывает ноты";
    target.innerHTML = `<div class="wait">${emblem()}<div><h3>${esc(stage)}</h3><p>Обычно это меньше минуты. Стили можно выбрать уже сейчас.</p></div><button class="pill" data-song="close">Отменить</button></div>`;
  } else {
    target.innerHTML = `<div class="sub"><h2>Ноты и слова</h2><div class="acts">${hasVoice() && !builtin() ? '<button class="pill" data-song="words">Новые слова</button>' : ""}<button class="pill" data-song="again">Снять заново</button></div></div>`
      + cover.song.parts.map((part, index) => `<article class="part" data-box="${index}"><header></header><div class="roll"></div>${sungNotes(part)
        ? `<textarea rows="${Math.max(2, part.words.split("\n").length)}" data-words="${index}" aria-label="Слова: ${partName(index)}" placeholder="Слова этой части"></textarea>` : ""}</article>`).join("");
    cover.song.parts.forEach((part, index) => {
      const words = target.querySelector(`[data-words="${index}"]`);
      if (words) words.value = part.words;
      renderPart(index);
    });
  }
}
const coverEngines = () => chosenEngines(coverForm.engine);
const coverTotal = () => (coverForm.styles.length + (coverForm.custom.trim() ? 1 : 0)) * coverEngines().length * coverForm.count;
function renderCoverForm() {
  localStorage.setItem("coverForm", JSON.stringify(coverForm));
  for (const [id, name] of [["coverVoice", "voice"], ["coverTempo", "tempo"], ["coverEngine", "engine"]]) {
    for (const button of $(`#${id}`).children) button.ariaPressed = String(button.dataset.value === coverForm[name]);
  }
  for (const button of $("#coverStyles").children) button.ariaPressed = String(coverForm.styles.includes(button.dataset.pick));
  $("#allStyles").textContent = coverForm.styles.length === state.styles.length ? "Снять все" : "Выбрать все";
  $("#ownTempo").textContent = cover.song ? `Как в песне, ${cover.song.bpm}` : "Как в песне";
  $("#coverCount").textContent = coverForm.count;
  const wordless = cover.song && coverForm.voice !== "none" && !hasWords();
  $("#voiceHint").textContent = !wordless ? "" : hasVoice() ? "Слов пока нет, поэтому мелодию сыграет инструмент. Впиши слова в части справа." : "В этой песне нет голоса, кавер тоже будет без слов.";
  const absent = coverEngines().flatMap((engine) => state.status?.missing?.[engine] || []);
  $("#coverHint").classList.toggle("bad", absent.length > 0);
  $("#coverHint").textContent = absent.length ? `В ComfyUI нет файла ${absent.join(", ")}` : coverEngines().includes("yue2") ? YUE2_TERMS : "";
  $("#coverEngineRow").hidden = builtin();
  $("#custom").placeholder = builtin() ? "Свой стиль, лучше по-английски: slow blues, harmonica" : "Свой стиль: блюз с губной гармошкой";
  const total = coverTotal();
  $("#coverGo").disabled = !cover.song || !total || absent.length > 0;
  $("#coverGo").textContent = !cover.id ? "Сначала выбери песню" : !total ? "Выбери хотя бы один стиль" : `Сделать ${total} ${plural(total, "кавер", "кавера", "каверов")}`;
}
function renderCoverScreen() {
  renderCovers();
  renderNotes();
  renderCoverForm();
}

/* действия */
const songActions = {
  all() {
    cover.all = true;
    renderCovers();
  },
  close: closeSong,
  async file() {
    const path = await dialogs.open({ title: "Песня для кавера", filters: [{ name: "Звук", extensions: AUDIO_TYPES }] });
    if (path) coverFromFile(path);
  },
  words() {
    $("#words").showModal();
    $("#theme").focus();
  },
  async again() {
    const { id } = cover;
    stopMelody();
    Object.assign(cover, { song: null, error: "", note: null });
    renderCoverScreen();
    const song = await call("forget_song", { id });
    if (song && cover.id === id) setSong(song);
  },
};
function fixNote(step) {
  const [index, b, n] = cover.note;
  const { voice } = cover.song.parts[index].bars[b];
  if (step) {
    voice[n].pitch += step;
    openSynth();
    beep(synth.context.currentTime + 0.02, 0.3, voice[n].pitch);
  } else {
    voice.splice(n, 1);
    cover.note = null;
  }
  renderPart(index);
  if (cover.note) $(`[data-note="${cover.note}"]`).focus();
  saveSong();
}
$("#cover").addEventListener("click", (event) => {
  const button = event.target.closest("button");
  if (!button) return;
  const data = button.dataset;
  if (data.song) songActions[data.song]();
  else if (data.pick) {
    coverForm.styles = coverForm.styles.includes(data.pick) ? coverForm.styles.filter((id) => id !== data.pick) : [...coverForm.styles, data.pick];
    renderCoverForm();
  } else if (data.note) {
    const before = cover.note;
    cover.note = String(before) === data.note ? null : data.note.split(",").map(Number);
    if (before) renderPart(before[0]);
    if (cover.note) renderPart(cover.note[0]);
    $(`[data-note="${data.note}"]`).focus();
  } else if (data.fix) fixNote(Number(data.fix));
  else if (data.from) playFrom(Number(data.from));
  else if (data.melody) playMelody(Number(data.melody));
  else if (data.part) {
    const part = cover.song.parts[data.part];
    part.on = !part.on;
    renderPart(Number(data.part));
    renderCoverForm();
    saveSong();
  }
});
$("#cover").addEventListener("keydown", (event) => {
  const step = { ArrowUp: 1, ArrowDown: -1, Delete: 0, Backspace: 0 }[event.key];
  if (step === undefined || !cover.note || !event.target.closest(".nt")) return;
  event.preventDefault();
  fixNote(step);
});
$("#notes").addEventListener("input", (event) => {
  const index = Number(event.target.dataset.words);
  const before = hasWords();
  cover.song.parts[index].words = event.target.value;
  if (hasWords() === before) renderPart(index);
  else cover.song.parts.forEach((_, i) => renderPart(i));
  renderCoverForm();
  saveSong();
});
for (const [id, name] of [["coverVoice", "voice"], ["coverTempo", "tempo"], ["coverEngine", "engine"]]) {
  $(`#${id}`).addEventListener("click", (event) => {
    const button = event.target.closest("button");
    if (button) { coverForm[name] = button.dataset.value; renderCoverForm(); }
  });
}
$("#allStyles").onclick = () => {
  coverForm.styles = coverForm.styles.length === state.styles.length ? [] : state.styles.map((style) => style.id);
  renderCoverForm();
};
$("#coverLess").onclick = () => { coverForm.count = Math.max(1, coverForm.count - 1); renderCoverForm(); };
$("#coverMore").onclick = () => { coverForm.count = Math.min(8, coverForm.count + 1); renderCoverForm(); };
$("#custom").value = coverForm.custom;
$("#custom").oninput = (event) => { coverForm.custom = event.target.value; renderCoverForm(); };
$("#coverForm").onsubmit = async (event) => {
  event.preventDefault();
  if ($("#coverGo").disabled) return;
  clearTimeout(saveTimer);
  const request = { id: cover.id, song: cover.song, styles: coverForm.styles, custom: coverForm.custom, engines: coverEngines(), count: coverForm.count, voice: coverForm.voice, own_tempo: coverForm.tempo === "own" };
  if ((await call("make_covers", { request })) !== undefined) $("main").scrollTop = 0;
};
$("#writeWords").onclick = async (event) => {
  event.preventDefault();
  const theme = $("#theme").value.trim();
  if (!theme) { $("#theme").focus(); return; }
  const { id } = cover;
  $("#writeWords").disabled = true;
  $("#writeWords").textContent = "Пишет…";
  const song = await call("new_words", { song: cover.song, theme });
  $("#writeWords").disabled = false;
  $("#writeWords").textContent = "Написать";
  if (!song || cover.id !== id) return;
  $("#words").close();
  setSong(song);
  saveSong();
};
listen("song", (event) => {
  const { id, song, error, cancelled } = event.payload;
  if (id !== cover.id || cancelled) return;
  if (song) setSong(song);
  else { cover.error = error; renderCoverScreen(); }
});

(async () => {
  const loaded = await invoke("load");
  Object.assign(state, loaded, loaded.queue);
  if (loaded.lost_folder) toast(`Папка ${loaded.lost_folder} не найдена, треки пока в ${loaded.folder}`);
  renderStyles();
  renderForm();
  renderJobs();
  if (state.tracks.length) select(state.tracks[0].id, false, state.tracks.map((track) => track.id));
  else renderTrack();
  await loadSetup();
  show(needsSetup() ? "setup" : "cover");
  startCover();
  await pollStatus();
  setInterval(pollStatus, 3000);
})();
