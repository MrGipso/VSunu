"use strict";
/* Первый запуск: одна кнопка, которая скачивает модели и проверяет видеокарту. */

const setup = { view: null, step: null, error: "", testing: false, speed: null };
/* файлы и диски считают в тысячах, как в проводнике */
const disk = (bytes) => (bytes / 1e9).toLocaleString("ru", { maximumFractionDigits: 1 });

const needsSetup = () => Boolean(state.settings.builtin && setup.view && !setup.view.ready);
function timeLeft(bytes) {
  const now = performance.now();
  const { speed } = setup;
  if (!speed) {
    setup.speed = { at: now, bytes, value: 0 };
    return "";
  }
  const seconds = (now - speed.at) / 1000;
  if (seconds > 1) {
    const current = Math.max(0, bytes - speed.bytes) / seconds;
    speed.value = speed.value ? speed.value * 0.85 + current * 0.15 : current;
    Object.assign(speed, { at: now, bytes });
  }
  if (!speed.value) return "";
  const left = (setup.view.total - bytes) / speed.value;
  const minutes = Math.ceil(left / 60);
  const text = minutes < 2 ? "меньше двух минут" : minutes < 90 ? `около ${minutes} ${plural(minutes, "минуты", "минут", "минут")}` : `около ${Math.round(left / 3600)} ${plural(Math.round(left / 3600), "часа", "часов", "часов")}`;
  return `осталось ${text}, ${(speed.value / 1e6).toLocaleString("ru", { maximumFractionDigits: 0 })} МБ/с`;
}

function gpuText({ gpu, gpu_error: error }) {
  if (!gpu) return [error, true];
  const memory = Math.round(gpu.total / 2 ** 30);
  if (memory < 6) return [`${gpu.name}, ${memory} ГБ. Памяти мало: нужно хотя бы 6 ГБ, лучше 8`, true];
  if (memory < 12) return [`${gpu.name}, ${memory} ГБ. Хватит, включится экономный режим`, false];
  return [`${gpu.name}, ${memory} ГБ`, false];
}

function renderSetup() {
  const { view, step, error, testing } = setup;
  if (!view) return;
  const done = step?.done ?? view.present;
  const [gpu, weak] = gpuText(view);
  const need = view.total - view.present + 1e9;
  const lack = view.free !== null && !view.busy && !view.ready && view.free < need;
  $("#setupTitle").textContent = view.ready ? (testing ? "Проверяю видеокарту" : "Всё готово") : "Осталось скачать модели";
  $("#setupText").textContent = view.ready
    ? testing ? "Делаю короткую пробу, это займёт до минуты." : "Перетащи песню на экран «Кавер» и выбери стили."
    : `Один раз, ${disk(view.total)} ГБ. Дальше музыка делается на твоей видеокарте, интернет не нужен.`;
  $("#setupGpu").textContent = gpu;
  $("#setupGpu").classList.toggle("bad", weak);
  $("#setupFolder").textContent = view.folder;
  $("#setupFree").textContent = view.free === null ? "" : `Свободно ${disk(view.free)} ГБ${lack ? `, а нужно ${disk(need)}` : ""}`;
  $("#setupFree").classList.toggle("bad", lack);
  $("#setupChoose").hidden = view.busy || view.ready;
  const started = view.busy || done > 0;
  $("#setupBar").hidden = !started || view.ready;
  $("#setupBar i").style.width = `${(100 * done) / view.total}%`;
  $("#setupBar").setAttribute("aria-valuenow", Math.round((100 * done) / view.total));
  const what = { check: "Проверяю файлы", retry: "Связь пропала, пробую снова" }[step?.kind];
  $("#setupStep").textContent = view.ready ? "" : !view.busy ? (started ? `Скачано ${disk(done)} из ${disk(view.total)} ГБ` : "")
    : what || [`${disk(done)} из ${disk(view.total)} ГБ`, timeLeft(done)].filter(Boolean).join(", ");
  $("#setupError").textContent = error;
  const main = $("#setupMain");
  main.disabled = testing || (!view.busy && !view.ready && (lack || !view.gpu));
  main.textContent = view.ready ? (testing ? "Проверяю…" : error ? "Проверить ещё раз" : "Сделать первый кавер")
    : view.busy ? "Пауза" : done >= view.total ? "Проверить и начать" : started ? "Продолжить" : `Скачать ${disk(view.total)} ГБ`;
  main.classList.toggle("quiet", view.busy);
  $("#setupComfy").hidden = view.busy || view.ready;
}

async function loadSetup() {
  setup.view = await invoke("setup_view").catch(() => setup.view);
  setup.step = setup.view?.step || null;
  renderSetup();
  renderStatus();
}
async function testEngine() {
  Object.assign(setup, { testing: true, error: "" });
  renderSetup();
  try {
    await invoke("try_engine");
  } catch (error) {
    setup.error = String(error);
  }
  setup.testing = false;
  renderSetup();
}
const setupActions = {
  async main() {
    const { view, error } = setup;
    if (view.busy) {
      call("pause_download");
    } else if (!view.ready) {
      Object.assign(setup, { error: "", speed: null });
      view.busy = true;
      renderSetup();
      call("download_models");
    } else if (error) {
      testEngine();
    } else {
      show("cover");
    }
  },
  async choose() {
    const path = await dialogs.open({ title: "Папка для моделей", directory: true });
    if (!path) return;
    const settings = await call("choose_models", { path });
    if (settings) state.settings = settings;
    setup.error = "";
    loadSetup();
  },
  async comfy() {
    const settings = await call("save_settings", { settings: { ...state.settings, builtin: false } });
    if (!settings) return;
    state.settings = settings;
    show("cover");
    pollStatus();
  },
};
$("#setup").addEventListener("click", (event) => {
  const action = event.target.closest("button")?.dataset.setup;
  if (action) setupActions[action]();
});
listen("setup", async (event) => {
  const { step, finished, error } = event.payload;
  if (step) {
    if (step.kind !== "load") setup.speed = null;
    setup.step = step;
    if (setup.view) setup.view.busy = true;
    renderSetup();
    renderStatus();
    return;
  }
  setup.error = error || "";
  await loadSetup();
  if (finished) {
    pollStatus();
    testEngine();
  }
});
