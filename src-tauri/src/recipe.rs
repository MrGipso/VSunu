//! Что именно просить у моделей: стили, замысел от Gemma 4 и графы ComfyUI.

use crate::score::{key_name, Part, Song};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const STYLES: &str = include_str!("../../ui/styles.json");
const BRIEF_PROMPT: &str = include_str!("../../workflows/brief_prompt.txt");
const BRIEF: &str = include_str!("../../workflows/brief.json");
const ACE: &str = include_str!("../../workflows/ace_music.json");
const YUE2: &str = include_str!("../../workflows/yue2.json");
const LISTEN: &str = include_str!("../../workflows/listen.json");
const WORDS_PROMPT: &str = include_str!("../../workflows/words_prompt.txt");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Ace,
    Yue2,
}

impl Engine {
    pub fn id(self) -> &'static str {
        match self {
            Self::Ace => "ace",
            Self::Yue2 => "yue2",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [Self::Ace, Self::Yue2].into_iter().find(|engine| engine.id() == id)
    }
}

#[derive(Clone, Deserialize)]
pub struct Style {
    pub id: String,
    pub label: String,
    pub bpm: u32,
    pub key: String,
    pub caption: String,
    pub vocal: String,
    pub instrumental: String,
    pub mix: String,
}

pub fn styles_json() -> Value {
    serde_json::from_str(STYLES).expect("styles.json")
}

pub fn style(id: &str) -> Option<Style> {
    let styles: Vec<Style> = serde_json::from_str(STYLES).expect("styles.json");
    styles.into_iter().find(|style| style.id == id)
}

/// Запрос из формы. Пустые поля заполняет Gemma 4.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Request {
    pub idea: String,
    pub style: String,
    pub engines: Vec<Engine>,
    pub count: usize,
    pub instrumental: bool,
    pub duration: f64,
    pub title: String,
    pub caption: String,
    pub lyrics: String,
    pub bpm: Option<u32>,
    pub key: String,
    pub seed: Option<u32>,
}

/// Ответ Gemma 4.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Brief {
    pub title: String,
    pub style: String,
    #[serde(deserialize_with = "loose_number")]
    pub bpm: u32,
    pub key: String,
    pub caption: String,
    pub mood: String,
    pub vocal: String,
    pub lyrics: String,
}

/// Модель иногда пишет темп строкой: "120" или "120 BPM".
fn loose_number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Number(number) => number.as_f64().unwrap_or(0.0) as u32,
        Value::String(text) => text.split(|c: char| !c.is_ascii_digit()).find_map(|part| part.parse().ok()).unwrap_or(0),
        _ => 0,
    })
}

/// Всё, что нужно для генерации одного трека, кроме seed.
#[derive(Clone, Debug, Default)]
pub struct Recipe {
    pub title: String,
    pub style: String,
    pub caption: String,
    pub lyrics: String,
    pub bpm: u32,
    pub key: String,
    pub duration: f64,
    /// Готовая партитура кавера; пусто, если ноты пишет сама модель.
    pub abc: String,
    pub language: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Voice {
    /// Поёт голос из описания стиля.
    #[default]
    Style,
    Male,
    Female,
    None,
}

/// Запрос с экрана «Кавер»: одна песня и сразу несколько стилей.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct CoverRequest {
    /// Трек библиотеки, на который делается кавер.
    pub id: String,
    pub song: Song,
    pub styles: Vec<String>,
    /// Свой стиль словами, ещё один кавер к выбранным.
    pub custom: String,
    pub engines: Vec<Engine>,
    pub count: usize,
    pub voice: Voice,
    /// Оставить темп песни, не подгоняя под стиль.
    pub own_tempo: bool,
}

fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0400}'..='\u{04ff}').contains(&c))
}

fn sections(duration: f64) -> &'static str {
    match duration {
        d if d < 80.0 => "[Verse 1], [Chorus]",
        d if d < 150.0 => "[Verse 1], [Chorus], [Verse 2], [Chorus]",
        _ => "[Verse 1], [Chorus], [Verse 2], [Chorus], [Bridge], [Chorus]",
    }
}

pub fn brief_graph(request: &Request, seed: u32) -> Value {
    let preset = style(&request.style);
    let mut prompt = format!("{BRIEF_PROMPT}\nIdea: {}\n", if request.idea.trim().is_empty() { "surprise me" } else { request.idea.trim() });
    match &preset {
        Some(style) => prompt.push_str(&format!("Genre is already chosen: {}\n", style.caption)),
        None if !request.caption.trim().is_empty() => prompt.push_str(&format!("Sound described by the user, follow it exactly: {}\n", request.caption.trim())),
        None => prompt.push_str("Genre: choose the one that fits the idea best\n"),
    }
    if request.instrumental {
        prompt.push_str("Vocals: none\n");
    } else if request.lyrics.trim().is_empty() {
        prompt.push_str(&format!("Vocals: yes\nSections: {}\n", sections(request.duration)));
    } else {
        prompt.push_str(&format!("Vocals: yes, the lyrics are ready, return an empty string for \"lyrics\". The lyrics:\n{}\n", request.lyrics.trim()));
    }
    prompt.push_str("\nJSON:");
    let mut graph: Value = serde_json::from_str(BRIEF).expect("brief.json");
    graph["2"]["inputs"]["prompt"] = json!(prompt);
    graph["2"]["inputs"]["sampling_mode.seed"] = json!(seed);
    graph
}

pub fn parse_brief(text: &str) -> Option<Brief> {
    let json = text.get(text.find('{')?..=text.rfind('}')?)?;
    // внутри строк модель может оставить настоящие переносы, JSON их не допускает
    let (mut clean, mut in_string, mut escaped) = (String::with_capacity(json.len()), false, false);
    for c in json.chars() {
        match c {
            '\n' if in_string => clean.push_str("\\n"),
            c if c.is_control() && in_string => {}
            c => clean.push(c),
        }
        if c == '"' && !escaped {
            in_string = !in_string;
        }
        escaped = c == '\\' && !escaped;
    }
    serde_json::from_str(&clean).ok()
}

/// Соединяет запрос, готовый стиль и замысел. То, что задал человек, всегда важнее.
pub fn resolve(request: &Request, brief: &Brief) -> Recipe {
    let preset = style(&request.style);
    let first = |options: &[&str]| options.iter().map(|text| text.trim()).find(|text| !text.is_empty()).unwrap_or_default().to_string();
    let preset_bpm = preset.as_ref().map_or(0, |style| style.bpm);
    let bpm = [request.bpm.unwrap_or(0), preset_bpm, brief.bpm, 120].into_iter().find(|bpm| (40..=240).contains(bpm)).unwrap_or(120);
    let key = first(&[&request.key, &brief.key, preset.as_ref().map_or("", |style| &style.key), "A minor"]);
    let lyrics = if request.instrumental { String::new() } else { first(&[&request.lyrics, &brief.lyrics]) };

    let own = request.caption.trim();
    let sound = match &preset {
        // проверенное описание стиля остаётся дословно, Gemma добавляет настроение,
        // без неё о чём трек рассказывает сама идея
        Some(style) if own.is_empty() || has_cyrillic(own) => first(&[&format!("{} {}", style.caption, first(&[&brief.mood, own, &request.idea]))]),
        Some(style) => format!("{} {own}", style.caption),
        None if own.is_empty() || has_cyrillic(own) => first(&[&brief.caption, own, &request.idea, "Modern pop."]),
        None => own.to_string(),
    };
    let voice = if lyrics.is_empty() {
        preset.as_ref().map_or("Instrumental, no vocals, no singing.".to_string(), |style| style.instrumental.clone())
    } else {
        let singer = preset.as_ref().map_or_else(|| first(&[&brief.vocal, "Solo lead singer."]), |style| style.vocal.clone());
        let language = if has_cyrillic(&lyrics) { " Russian-language vocals, clear diction." } else { " Clear diction." };
        format!("{singer}{language}")
    };
    let mix = preset.as_ref().map_or("Polished full modern mix.", |style| &style.mix);
    let short_idea = if request.idea.chars().count() <= 40 { request.idea.trim_end_matches('.') } else { "" };
    let title = first(&[&request.title, &brief.title, short_idea, preset.as_ref().map_or("", |style| &style.label), "Без названия"]);
    Recipe {
        style: first(&[preset.as_ref().map_or("", |style| &style.label), &brief.style, "Свой стиль"]),
        caption: format!("{} {bpm} BPM, 4/4, {key}. {voice} {mix}", sentence(&sound)),
        title,
        language: if has_cyrillic(&lyrics) { "ru".into() } else { "en".into() },
        lyrics,
        bpm,
        key,
        duration: request.duration,
        abc: String::new(),
    }
}

fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) { text.to_string() } else { format!("{text}.") }
}

/// Описание и партитура кавера: стиль от пресета или от Gemma, мелодия и слова от песни.
pub fn resolve_cover(request: &Request, brief: &Brief, song: &Song, voice: Voice, own_tempo: bool) -> Recipe {
    let mut brief = brief.clone();
    let wanted = style(&request.style).map_or(brief.bpm, |style| style.bpm);
    let bpm = if own_tempo || wanted == 0 { song.bpm } else { song.tempo(wanted) };
    let request = Request { idea: String::new(), bpm: Some(bpm), key: key_name(&song.key), duration: song.duration(bpm), lyrics: song.lyrics(), ..request.clone() };
    if brief.vocal.trim().is_empty() {
        brief.vocal = "Clear expressive female lead vocal.".into();
    }
    let mut recipe = resolve(&request, &brief);
    recipe.caption = recipe.caption.replace("4/4", &song.meter);
    let singer = style(&request.style).map_or(brief.vocal.clone(), |style| style.vocal);
    if let (Voice::Male | Voice::Female, false) = (voice, recipe.lyrics.is_empty()) {
        recipe.caption = recipe.caption.replace(&singer, &with_singer(&singer, voice));
    }
    let low = match voice {
        Voice::Male => true,
        Voice::Female => false,
        _ => !singer.to_lowercase().contains("female"),
    };
    if !has_cyrillic(&recipe.lyrics) && !song.language.is_empty() {
        recipe.language = song.language.clone();
    }
    recipe.abc = song.abc(bpm, !recipe.lyrics.is_empty(), low);
    recipe
}

/// Меняет пол певца в описании, сохраняя манеру: «Raspy male lead vocal.»
fn with_singer(text: &str, voice: Voice) -> String {
    let sex = if voice == Voice::Male { "male" } else { "female" };
    let mut found = false;
    let words: Vec<&str> = text
        .split(' ')
        .map(|word| match word.to_lowercase().as_str() {
            "male" | "female" => {
                found = true;
                sex
            }
            _ => word,
        })
        .collect();
    if found { words.join(" ") } else { format!("{} Solo {sex} lead singer.", sentence(text)) }
}

pub fn music_graph(engine: Engine, caption: &str, lyrics: &str, duration: f64, seed: u32) -> Value {
    let template = match engine {
        Engine::Ace => ACE,
        Engine::Yue2 => YUE2,
    };
    let mut graph: Value = serde_json::from_str(template).expect("шаблон музыки");
    for node in ["2", "3", "6"] {
        let inputs = graph[node]["inputs"].as_object_mut().expect("узел шаблона");
        for (name, value) in [
            ("caption", json!(caption)),
            ("style", json!(caption)),
            ("lyrics", json!(lyrics)),
            ("duration", json!(duration)),
            ("max_duration", json!(duration)),
            ("seed", json!(seed)),
        ] {
            if let Some(input) = inputs.get_mut(name) {
                *input = value;
            }
        }
    }
    graph
}

/// Тот же граф, но узел, который пишет ноты, заменён готовой партитурой.
pub fn cover_graph(engine: Engine, recipe: &Recipe, seed: u32) -> Value {
    let mut graph = music_graph(engine, &recipe.caption, &recipe.lyrics, recipe.duration.round(), seed);
    let nodes = graph.as_object_mut().expect("граф");
    nodes.remove("2");
    nodes.remove("9");
    graph["3"]["inputs"]["abc"] = json!(recipe.abc);
    if engine == Engine::Ace {
        let language = if recipe.lyrics.is_empty() { "zxx" } else { &recipe.language };
        let meter = recipe.abc.lines().find_map(|line| line.strip_prefix("M:")).unwrap_or("4/4");
        let plan = format!("caption: {}\nbpm: {}\nkeyscale: {}\nlanguage: {language}\ntimesignature: {meter}", json!(recipe.caption), recipe.bpm, recipe.key);
        graph["3"]["inputs"]["use_abc"] = json!(true);
        graph["3"]["inputs"]["plan_mode.plan"] = json!(plan);
    }
    graph
}

/// Снимает ноты с файла, уже загруженного в ComfyUI.
pub fn listen_graph(audio: &str) -> Value {
    let mut graph: Value = serde_json::from_str(LISTEN).expect("listen.json");
    graph["2"]["inputs"]["audio"] = json!(audio);
    graph
}

/// Просит Gemma 4 написать новые слова на ту же мелодию.
pub fn words_graph(song: &Song, theme: &str, seed: u32) -> Value {
    let mut plan = String::new();
    for (index, part) in song.parts.iter().enumerate().filter(|(_, part)| part.on && part.notes() > 0) {
        let lines: Vec<String> = part.phrases().iter().map(ToString::to_string).collect();
        plan.push_str(&format!("[{}] {}, {} lines, syllables per line: {}\n", index + 1, part.kind, lines.len(), lines.join(", ")));
    }
    let mut graph: Value = serde_json::from_str(BRIEF).expect("brief.json");
    graph["2"]["inputs"]["prompt"] = json!(format!("{WORDS_PROMPT}\nTheme: {}\n\n{plan}", theme.trim()));
    graph["2"]["inputs"]["sampling_mode.seed"] = json!(seed);
    graph
}

/// Раскладывает ответ Gemma по частям. Возвращает, нашлось ли хоть что-то.
pub fn put_words(song: &mut Song, answer: &str) -> bool {
    let mut current = None;
    let mut found: Vec<(usize, Vec<&str>)> = Vec::new();
    for line in answer.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("```")) {
        if let Some(number) = line.strip_prefix('[').and_then(|rest| rest.split(']').next()).and_then(|number| number.trim().parse::<usize>().ok()) {
            current = Some(number);
            found.push((number, Vec::new()));
        } else if current.is_some() {
            found.last_mut().unwrap().1.push(line);
        }
    }
    let mut any = false;
    for (number, lines) in found {
        let part = song.parts.get_mut(number.wrapping_sub(1)).filter(|part| part.on && part.notes() > 0 && !lines.is_empty());
        if let Some(part) = part {
            part.words = lines.join("\n");
            any = true;
        }
    }
    // припевы с одинаковой мелодией поются одними словами
    let first = song.parts.iter().find(|part| part.kind == "chorus" && part.on && part.notes() > 0).cloned();
    if let Some(first) = first {
        let same = |part: &&mut Part| part.kind == "chorus" && part.notes().abs_diff(first.notes()) <= 2;
        song.parts.iter_mut().filter(same).for_each(|part| part.words = first.words.clone());
    }
    any
}

/// Файлы моделей из шаблонов: (папка ComfyUI, файл).
pub fn required_models(part: &str) -> Vec<(&'static str, String)> {
    let template = match part {
        "ace" => ACE,
        "yue2" => YUE2,
        "listen" => LISTEN,
        _ => BRIEF,
    };
    let graph: Value = serde_json::from_str(template).expect("шаблон");
    let fields = [("ckpt_name", "checkpoints"), ("clip_name", "text_encoders"), ("audio_encoder_name", "audio_encoders")];
    let nodes = graph.as_object().into_iter().flat_map(|nodes| nodes.values());
    nodes.flat_map(|node| fields.iter().filter_map(|(field, folder)| Some((*folder, node["inputs"][*field].as_str()?.to_string())))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_is_read_from_a_markdown_answer() {
        let text = "```json\n{\"title\": \"Старая Волга\", \"bpm\": \"110 BPM\", \"lyrics\": \"[Verse 1]\nРжавый \\\"бок\\\"\nИ вид\"}\n```";
        let brief = parse_brief(text).unwrap();
        assert_eq!((brief.title.as_str(), brief.bpm), ("Старая Волга", 110));
        assert_eq!(brief.lyrics, "[Verse 1]\nРжавый \"бок\"\nИ вид");
        assert!(parse_brief("не знаю").is_none());
    }

    #[test]
    fn user_fields_win_over_the_model() {
        let request = Request { style: "jazz".into(), title: "Моё".into(), bpm: Some(70), lyrics: "[Verse 1]\nТихий свет".into(), ..Request::default() };
        let brief = Brief { title: "Другое".into(), bpm: 150, key: "C minor".into(), mood: "Rain outside.".into(), lyrics: "чужое".into(), ..Brief::default() };
        let recipe = resolve(&request, &brief);
        assert_eq!((recipe.title.as_str(), recipe.bpm, recipe.style.as_str()), ("Моё", 70, "Джаз"));
        assert_eq!(recipe.lyrics, "[Verse 1]\nТихий свет");
        assert!(recipe.caption.contains("tenor saxophone") && recipe.caption.contains("Rain outside. 70 BPM, 4/4, C minor."), "{}", recipe.caption);
        assert!(recipe.caption.contains("Russian-language vocals"));
    }

    #[test]
    fn works_without_the_text_model() {
        let recipe = resolve(&Request { style: "drift".into(), instrumental: true, lyrics: "лишнее".into(), ..Request::default() }, &Brief::default());
        assert_eq!((recipe.title.as_str(), recipe.bpm), ("Дрифт-фонк", 160));
        assert!(recipe.lyrics.is_empty() && recipe.caption.contains("no lead singer"));
        let own = resolve(&Request { idea: "Песня про кота".into(), ..Request::default() }, &Brief::default());
        assert!(own.caption.starts_with("Песня про кота. 120 BPM"), "{}", own.caption);
        let jazz = resolve(&Request { idea: "Тихий вечер у окна.".into(), style: "jazz".into(), ..Request::default() }, &Brief::default());
        assert_eq!(jazz.title, "Тихий вечер у окна");
        assert!(jazz.caption.contains("Тихий вечер у окна. ") && jazz.caption.contains("saxophone"), "{}", jazz.caption);
    }

    #[test]
    fn graphs_receive_the_values() {
        let ace = music_graph(Engine::Ace, "cap", "lyr", 90.0, 7);
        assert_eq!((&ace["2"]["inputs"]["caption"], &ace["3"]["inputs"]["duration"], &ace["6"]["inputs"]["seed"]), (&json!("cap"), &json!(90.0), &json!(7)));
        let yue = music_graph(Engine::Yue2, "cap", "", 90.0, 7);
        assert_eq!((&yue["2"]["inputs"]["style"], &yue["3"]["inputs"]["max_duration"]), (&json!("cap"), &json!(90.0)));
        assert!(yue["2"]["inputs"].get("duration").is_none());
        assert_eq!(required_models("listen"), [("audio_encoders", "sheetsage2_bf16.safetensors".to_string())]);
        assert_eq!(styles_json().as_array().unwrap().len(), 15);
    }

    fn song() -> Song {
        let mut song = crate::score::parse("X:1\nM:4/4\nL:1/16\nQ:1/4=95\nK:D\n% verse\nV: Vocal\n\"D\"d'4d'4f'4f'4|\"G\"b16|\nV: Ins\nZ2|\n% chorus\nV: Vocal\n\"A\"a8a8|z16|\nV: Ins\nZ2|\n").unwrap();
        song.lay_words("[Verse 1]\nТихий свет реки\n[Chorus]\nПой со мной");
        song
    }

    #[test]
    fn cover_keeps_the_song_and_takes_the_style() {
        let request = Request { style: "rock".into(), title: "Свет, рок".into(), idea: "Кавер на «Свет»".into(), ..Request::default() };
        let recipe = resolve_cover(&request, &Brief::default(), &song(), Voice::Style, false);
        assert_eq!((recipe.bpm, recipe.key.as_str(), recipe.style.as_str()), (118, "D major", "Рок"));
        assert_eq!(recipe.lyrics, "[Verse 1]\nТихий свет реки\n\n[Chorus]\nПой со мной");
        assert!(recipe.caption.contains("118 BPM, 4/4, D major. Powerful raspy male lead vocal. Russian-language"), "{}", recipe.caption);
        assert!(!recipe.caption.contains("Кавер"), "{}", recipe.caption);
        assert!(recipe.abc.contains("Q:1/4=118") && recipe.abc.contains("\"D\"D4D4F4F4|"), "{}", recipe.abc);
        let graph = cover_graph(Engine::Ace, &recipe, 7);
        assert!(graph.get("2").is_none() && graph.get("9").is_none() && graph["3"]["inputs"]["abc"].is_string());
        assert!(graph["3"]["inputs"]["plan_mode.plan"].as_str().unwrap().ends_with("bpm: 118\nkeyscale: D major\nlanguage: ru\ntimesignature: 4/4"));

        let female = resolve_cover(&request, &Brief::default(), &song(), Voice::Female, true);
        assert!(female.bpm == 95 && female.caption.contains("raspy female lead vocal"), "{}", female.caption);
        let silent = resolve_cover(&Request { instrumental: true, ..request }, &Brief::default(), &song(), Voice::None, false);
        assert!(silent.lyrics.is_empty() && silent.caption.contains("no singing") && silent.abc.contains("V: Ins\nd4d4f4f4|"), "{}", silent.abc);
    }

    #[test]
    fn new_words_go_to_their_parts() {
        let mut song = song();
        let prompt = words_graph(&song, "про кота", 1)["2"]["inputs"]["prompt"].as_str().unwrap().to_string();
        assert!(prompt.contains("[1] verse, 1 lines, syllables per line: 5") && prompt.contains("Theme: про кота"), "{prompt}");
        assert!(put_words(&mut song, "Вот:\n[1]\nРыжий кот не спит\n\n[2]\nСпи, мой кот\n[9]\nлишнее"));
        assert_eq!((song.parts[0].words.as_str(), song.parts[1].words.as_str()), ("Рыжий кот не спит", "Спи, мой кот"));
        assert!(!put_words(&mut song, "не знаю"));
    }
}
