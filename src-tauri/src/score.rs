//! Ноты песни: разбор ABC от SheetSage2, ACE Music и YuE2, части со словами и
//! сборка партитуры для кавера.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Длиннее этого часть делится на фразы, чтобы слова было удобно сверять с нотами.
const LONG_PART: usize = 10;
/// Запас в конце кавера, чтобы последняя нота успела затихнуть.
const TAIL_SECONDS: f64 = 4.0;
const LETTERS: &str = "CDEFGAB";
const SCALE: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub at: u32,
    pub len: u32,
    /// Номер MIDI.
    pub pitch: i32,
    /// Нота тянется в следующий такт.
    #[serde(default)]
    pub tie: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// Секунда исходной записи, с которой начинается такт.
    pub start: f64,
    pub chords: Vec<(u32, String)>,
    pub voice: Vec<Note>,
    /// Мелодия инструментов: вступление, проигрыши, подголоски.
    pub lead: Vec<Note>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// Метка из нот: `verse`, `chorus`, `intro`…
    pub kind: String,
    pub on: bool,
    pub words: String,
    pub bars: Vec<Bar>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Song {
    pub bpm: u32,
    /// Тональность в записи ABC: `D`, `F#m`.
    pub key: String,
    pub meter: String,
    /// Длина такта и знаменатель L: все `at` и `len` считаются в этих долях.
    pub size: u32,
    pub unit: u32,
    /// Язык слов по мнению Whisper, например `ru`.
    pub language: String,
    pub parts: Vec<Part>,
}

/// Сколько знаков при ключе: диезы больше нуля, бемоли меньше.
fn signature(key: &str) -> i32 {
    let minor = key.ends_with('m');
    let root = key.trim_end_matches('m');
    let place = "FCGDAEB".find(root.chars().next().unwrap_or('C')).unwrap_or(1) as i32 - 1;
    let shift = root.matches('#').count() as i32 - root.matches('b').count() as i32;
    place + 7 * shift - if minor { 3 } else { 0 }
}

fn key_accidentals(key: &str) -> [i32; 7] {
    let count = signature(key);
    let order = if count > 0 { "FCGDAEB" } else { "BEADGCF" };
    let mut marks = [0; 7];
    for letter in order.chars().take(count.unsigned_abs() as usize) {
        marks[LETTERS.find(letter).unwrap()] = count.signum();
    }
    marks
}

/// «F#m» словами, как это понимают модели: «F sharp minor».
pub fn key_name(key: &str) -> String {
    let root = key.trim_end_matches('m').replace('#', " sharp").replace('b', " flat");
    format!("{root} {}", if key.ends_with('m') { "minor" } else { "major" })
}

/// Число слогов, то есть гласных. В английском соседние гласные считаются вместе.
fn syllables(text: &str) -> usize {
    let (mut count, mut after_vowel) = (0, false);
    for c in text.to_lowercase().chars() {
        let latin = "aeiouyáéíóúàèìòùäöüâêîôû".contains(c);
        count += usize::from("аеёиоуыэюяіїє".contains(c) || (latin && !after_vowel));
        after_vowel = latin;
    }
    count
}

struct Raw {
    label: Option<String>,
    size: u32,
    bar: Bar,
}

/// Состояние одного голоса при чтении строк.
struct Voice {
    size: u32,
    key: [i32; 7],
    bar: usize,
}

/// Темп из строки `Q:1/4=120`.
pub fn written_tempo(abc: &str) -> Option<u32> {
    let line = abc.lines().find_map(|line| line.strip_prefix("Q:"))?;
    line.rsplit('=').next()?.trim().parse().ok().filter(|bpm| *bpm > 0)
}

/// Та же партитура в другом темпе.
pub fn with_tempo(abc: &str, bpm: u32) -> String {
    let line = |line: &str| if line.starts_with("Q:") { format!("Q:1/4={bpm}\n") } else { format!("{line}\n") };
    abc.lines().map(line).collect()
}

pub fn parse(abc: &str) -> Result<Song, String> {
    let fraction = |text: &str| -> Option<(u32, u32)> {
        let (top, bottom) = text.trim().split_once('/')?;
        Some((top.parse().ok()?, bottom.parse().ok()?)).filter(|(top, bottom)| *top > 0 && *bottom > 0)
    };
    let bad = || "Не удалось прочитать ноты".to_string();
    let header = |name: &str| abc.lines().find_map(|line| line.strip_prefix(name)).map(str::trim).ok_or_else(bad);
    let (top, bottom) = fraction(header("M:")?).ok_or_else(bad)?;
    let (_, unit) = fraction(header("L:")?).ok_or_else(bad)?;
    let bpm: u32 = header("Q:")?.rsplit('=').next().and_then(|text| text.parse().ok()).filter(|bpm| *bpm > 0).ok_or_else(bad)?;
    let key = header("K:")?.to_string();

    let bar_size = |top: u32, bottom: u32| top * unit / bottom;
    let mut raw: Vec<Raw> = Vec::new();
    let mut label = None;
    let mut voices: [Voice; 2] = std::array::from_fn(|_| Voice { size: bar_size(top, bottom), key: key_accidentals(&key), bar: 0 });
    let mut current = 0;
    for line in abc.lines().skip_while(|line| !line.starts_with("K:")).skip(1).map(str::trim) {
        if let Some(text) = line.strip_prefix('%') {
            label = Some(text.trim().to_lowercase());
        } else if let Some(name) = line.strip_prefix("V:") {
            current = usize::from(name.trim().starts_with("Ins"));
        } else if let Some(meter) = line.strip_prefix("M:") {
            let (top, bottom) = fraction(meter).ok_or_else(bad)?;
            voices[current].size = bar_size(top, bottom);
        } else if let Some(key) = line.strip_prefix("K:") {
            voices[current].key = key_accidentals(key.trim());
        } else {
            read_line(line, current, &mut voices[current], &mut raw, &mut label);
        }
    }
    if raw.iter().all(|raw| raw.bar.voice.is_empty() && raw.bar.lead.is_empty()) {
        return Err("В этой записи не нашлось мелодии".into());
    }
    let mut song = Song { bpm, key, meter: format!("{top}/{bottom}"), size: bar_size(top, bottom), unit, ..Song::default() };
    song.collect(raw);
    song.normal_tempo();
    Ok(song)
}

fn read_line(line: &str, voice: usize, state: &mut Voice, raw: &mut Vec<Raw>, label: &mut Option<String>) {
    let text: Vec<char> = line.chars().collect();
    let number = |i: &mut usize| {
        let from = *i;
        while text.get(*i).is_some_and(char::is_ascii_digit) {
            *i += 1;
        }
        text[from..*i].iter().collect::<String>().parse::<u32>().ok()
    };
    let (mut i, mut at, mut marks) = (0, 0, state.key);
    let mut bar = Bar::default();
    let mut finish = |bar: &mut Bar, state: &mut Voice| {
        if raw.len() <= state.bar {
            raw.push(Raw { label: None, size: state.size, bar: Bar::default() });
        }
        let target = &mut raw[state.bar];
        if voice == 0 {
            target.label = label.take();
            target.bar.chords = std::mem::take(&mut bar.chords);
            target.bar.voice = std::mem::take(&mut bar.voice);
        } else {
            target.bar.lead = std::mem::take(&mut bar.voice);
        }
        state.bar += 1;
    };
    while i < text.len() {
        match text[i] {
            '"' => {
                let end = (i + 1..text.len()).find(|j| text[*j] == '"').unwrap_or(text.len());
                bar.chords.push((at, text[i + 1..end].iter().collect()));
                i = end + 1;
            }
            '[' => {
                let end = (i..text.len()).find(|j| text[*j] == ']').unwrap_or(text.len());
                let inside: String = text[i + 1..end].iter().collect();
                if let Some(key) = inside.strip_prefix("K:") {
                    state.key = key_accidentals(key);
                    marks = state.key;
                }
                i = end + 1;
            }
            'Z' => {
                i += 1;
                for _ in 0..number(&mut i).unwrap_or(1) {
                    finish(&mut bar, state);
                }
                // черта после Z уже учтена
                i += usize::from(text.get(i) == Some(&'|'));
            }
            '|' => {
                finish(&mut bar, state);
                (at, marks) = (0, state.key);
                i += 1;
            }
            c if "^_=".contains(c) || c.is_ascii_alphabetic() => {
                let mut accidental = None;
                while let Some(mark) = text.get(i).filter(|c| "^_=".contains(**c)) {
                    accidental = Some(accidental.unwrap_or(0) + match mark { '^' => 1, '_' => -1, _ => 0 });
                    i += 1;
                }
                let Some(letter) = text.get(i).copied() else { break };
                i += 1;
                let mut octave = if letter.is_ascii_lowercase() { 1 } else { 0 };
                while let Some(mark) = text.get(i).filter(|c| "',".contains(**c)) {
                    octave += if *mark == '\'' { 1 } else { -1 };
                    i += 1;
                }
                let len = number(&mut i).unwrap_or(1);
                let tie = text.get(i) == Some(&'-');
                i += usize::from(tie);
                if let Some(step) = LETTERS.find(letter.to_ascii_uppercase()) {
                    if let Some(accidental) = accidental {
                        marks[step] = accidental;
                    }
                    let pitch = 60 + 12 * octave + SCALE[step] + marks[step];
                    match bar.voice.last_mut() {
                        // внутри такта связанные ноты — это одна нота
                        Some(last) if last.tie && last.pitch == pitch && last.at + last.len == at => {
                            last.len += len;
                            last.tie = tie;
                        }
                        _ => bar.voice.push(Note { at, len, pitch, tie }),
                    }
                }
                at += len;
            }
            _ => i += 1,
        }
    }
}

impl Song {
    /// Раскладывает такты по частям, убирая сбои счёта: лишние короткие такты.
    fn collect(&mut self, raw: Vec<Raw>) {
        let second = 240.0 / f64::from(self.bpm * self.unit);
        // Неполный первый такт дополнен паузой, запись начинается с первого аккорда.
        let mut clock = -f64::from(raw[0].bar.chords.first().map_or(0, |chord| chord.0)) * second;
        let mut sizes: HashMap<u32, usize> = HashMap::new();
        raw.iter().for_each(|raw| *sizes.entry(raw.size).or_default() += 1);
        let usual = sizes.into_iter().max_by_key(|(size, count)| (*count, *size)).map_or(self.size, |(size, _)| size);
        if usual != self.size {
            self.size = usual;
            self.meter = if usual % (self.unit / 4) == 0 { format!("{}/4", usual / (self.unit / 4)) } else { format!("{usual}/{}", self.unit) };
        }
        let mut waiting = None;
        for Raw { label, size, mut bar } in raw {
            waiting = label.or(waiting);
            bar.start = clock.max(0.0);
            clock += f64::from(size) * second;
            if size != usual && bar.voice.is_empty() && bar.lead.is_empty() {
                continue;
            }
            for notes in [&mut bar.voice, &mut bar.lead] {
                notes.retain(|note| note.at < usual);
                notes.iter_mut().for_each(|note| note.len = note.len.min(usual - note.at));
            }
            bar.chords.retain(|chord| chord.0 < usual);
            match (waiting.take(), self.parts.last_mut()) {
                (None, Some(part)) => part.bars.push(bar),
                (kind, _) => self.parts.push(Part { kind: kind.unwrap_or_else(|| "verse".into()), on: true, words: String::new(), bars: vec![bar] }),
            }
        }
        // обрывок в один такт — это хвост предыдущей части
        for index in (1..self.parts.len()).rev() {
            if self.parts[index].bars.len() < 2 {
                let part = self.parts.remove(index);
                self.parts[index - 1].bars.extend(part.bars);
            }
        }
        if !self.has_voice() {
            self.bars_mut().for_each(|bar| bar.voice = std::mem::take(&mut bar.lead));
        }
    }

    /// Счёт вдвое медленнее обычного переводится в привычный: 59 BPM на 2/4 — это 118 на 4/4.
    fn normal_tempo(&mut self) {
        if self.bpm >= 70 || self.meter != "2/4" {
            return;
        }
        self.bpm *= 2;
        self.size *= 2;
        self.meter = "4/4".into();
        self.bars_mut().for_each(|bar| {
            bar.chords.iter_mut().for_each(|chord| chord.0 *= 2);
            for note in bar.voice.iter_mut().chain(&mut bar.lead) {
                note.at *= 2;
                note.len *= 2;
            }
        });
    }

    fn bars_mut(&mut self) -> impl Iterator<Item = &mut Bar> {
        self.parts.iter_mut().flat_map(|part| &mut part.bars)
    }

    fn has_voice(&self) -> bool {
        self.parts.iter().any(|part| part.notes() > 0)
    }

    /// Раскладывает готовый текст по частям, где есть голос.
    pub fn lay_words(&mut self, lyrics: &str) {
        let mut blocks: Vec<(String, Vec<&str>)> = vec![(String::new(), Vec::new())];
        for line in lyrics.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if line.starts_with('[') {
                blocks.push((line.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase(), Vec::new()));
            } else {
                blocks.last_mut().unwrap().1.push(line);
            }
        }
        blocks.retain(|block| !block.1.is_empty());
        let mut sung: Vec<&mut Part> = self.parts.iter_mut().filter(|part| part.notes() > 0).collect();
        // [Verse 1] достаётся ближайшему куплету, напев во вступлении остаётся без слов
        let mut next = 0;
        let places: Option<Vec<usize>> = blocks
            .iter()
            .map(|(tag, _)| {
                let place = next + sung[next..].iter().position(|part| part.kind == *tag)?;
                next = place + 1;
                Some(place)
            })
            .collect();
        match places {
            Some(places) => places.into_iter().zip(blocks).for_each(|(place, block)| sung[place].words = block.1.join("\n")),
            None => spread(&blocks.into_iter().flat_map(|block| block.1).collect::<Vec<_>>(), &mut sung),
        }
    }

    /// На пении без слов Whisper выдумывает короткие фразы: текста выходит
    /// в разы меньше, чем нот. В настоящих песнях слогов и нот почти поровну.
    pub fn forget_invented_words(&mut self) {
        let notes: usize = self.parts.iter().map(Part::notes).sum();
        let sung: usize = self.parts.iter().map(|part| syllables(&part.words)).sum();
        if sung * 5 < notes * 2 {
            self.parts.iter_mut().for_each(|part| part.words.clear());
        }
    }

    /// Делит длинные части по паузам в мелодии, примерно по восемь тактов.
    pub fn split_long(&mut self) {
        let size = self.size;
        let mut parts = Vec::new();
        for mut part in std::mem::take(&mut self.parts) {
            let words = std::mem::take(&mut part.words);
            let first = parts.len();
            while part.bars.len() > LONG_PART {
                let pause = |cut: usize| rest_around(&part.bars, cut, size) - (cut as f64 - 8.0).abs() * 0.1;
                let cut = (4..=LONG_PART.min(part.bars.len() - 2)).max_by(|a, b| pause(*a).total_cmp(&pause(*b))).unwrap_or(8);
                let rest = part.bars.split_off(cut);
                parts.push(Part { bars: std::mem::replace(&mut part.bars, rest), ..part.clone() });
            }
            parts.push(part);
            let mut sung: Vec<&mut Part> = parts[first..].iter_mut().filter(|part| part.notes() > 0).collect();
            spread(&words.lines().collect::<Vec<_>>(), &mut sung);
        }
        self.parts = parts;
    }

    /// Отрезки записи, где поют: (номер части, начало, конец) в секундах.
    pub fn sung_spans(&self) -> Vec<(usize, f64, f64)> {
        self.spans().into_iter().filter(|span| self.parts[span.0].notes() > 0).collect()
    }

    /// Поют там, где в нотах только инструмент: эти такты становятся отдельной
    /// частью, а мелодию инструмента в них берёт голос.
    pub fn give_voice(&mut self, index: usize, from: f64, to: f64) {
        let length = 240.0 * f64::from(self.size) / f64::from(self.bpm * self.unit);
        let mut pitches: Vec<i32> = self.parts.iter().flat_map(|part| &part.bars).flat_map(|bar| &bar.voice).map(|note| note.pitch).collect();
        pitches.sort_unstable();
        let usual = pitches.get(pitches.len() / 2).copied();
        let mut part = self.parts.remove(index);
        let count = part.bars.len();
        // начало строки распознаётся с точностью до доли-двух, лишний такт из-за этого не нужен
        let first = part.bars.iter().position(|bar| bar.start + length * 0.75 > from).filter(|first| *first > 1).unwrap_or(0);
        let last = part.bars.iter().position(|bar| bar.start + length * 0.25 > to).filter(|last| *last > first && last + 1 < count).unwrap_or(count);
        let after = part.bars.split_off(last);
        let mut bars = part.bars.split_off(first);
        let mut own: Vec<i32> = bars.iter().flat_map(|bar| &bar.lead).map(|note| note.pitch).collect();
        own.sort_unstable();
        let shift = match (usual, own.get(own.len() / 2)) {
            (Some(usual), Some(middle)) => 12 * (f64::from(usual - middle) / 12.0).round() as i32,
            _ => 0,
        };
        for bar in &mut bars {
            bar.voice = std::mem::take(&mut bar.lead);
            bar.voice.iter_mut().for_each(|note| note.pitch += shift);
        }
        let kind = part.kind.clone();
        let pieces = [(kind.clone(), std::mem::take(&mut part.bars)), ("verse".to_string(), bars), (kind, after)];
        let pieces = pieces.into_iter().filter(|piece| !piece.1.is_empty()).map(|(kind, bars)| Part { kind, on: true, words: String::new(), bars });
        self.parts.splice(index..index, pieces);
    }

    /// То же для всех частей, и с голосом, и без.
    pub fn spans(&self) -> Vec<(usize, f64, f64)> {
        let length = |bars: &[Bar]| 240.0 * f64::from(self.size) * bars.len() as f64 / f64::from(self.bpm * self.unit);
        self.parts.iter().enumerate().filter(|(_, part)| !part.bars.is_empty()).map(|(index, part)| (index, part.bars[0].start, part.bars[0].start + length(&part.bars))).collect()
    }

    /// Темп кавера: ближе к стилю, но не так далеко от песни, чтобы её было не узнать.
    pub fn tempo(&self, style: u32) -> u32 {
        let own = f64::from(self.bpm);
        f64::from(style).clamp(own * 0.8, own * 1.35).round() as u32
    }

    pub fn duration(&self, bpm: u32) -> f64 {
        let bars: usize = self.active().map(|part| part.bars.len()).sum();
        240.0 * f64::from(self.size) * bars as f64 / f64::from(bpm * self.unit) + TAIL_SECONDS
    }

    fn active(&self) -> impl Iterator<Item = &Part> {
        self.parts.iter().filter(|part| part.on && !part.bars.is_empty())
    }

    /// Текст с метками частей для модели; пусто, если слов нет.
    pub fn lyrics(&self) -> String {
        if !self.has_words() {
            return String::new();
        }
        let mut verse = 0;
        let last = self.active().count() - 1;
        let block = |(place, part): (usize, &Part)| {
            let tag = match part.role(place, last) {
                "verse" => {
                    verse += 1;
                    format!("Verse {verse}")
                }
                kind => kind.split('-').map(capital).collect::<Vec<_>>().join("-"),
            };
            format!("[{tag}]\n{}", part.words.trim())
        };
        self.active().enumerate().map(block).collect::<Vec<_>>().join("\n\n").replace("]\n\n", "]\n")
    }

    fn has_words(&self) -> bool {
        self.active().any(Part::has_words)
    }

    /// Партитура кавера. Без слов мелодию голоса играет инструмент.
    pub fn abc(&self, bpm: u32, sung: bool, low_voice: bool) -> String {
        let target = match (sung, low_voice) {
            (true, true) => 60,
            (true, false) => 71,
            (false, _) => 72,
        };
        let shift = self.octave_shift(target);
        let mut out = format!(
            "X:1\nT:\nM:{}\nL:1/{}\nQ:1/4={bpm}\nV: Vocal clef=treble name=\"Vocal Melody\" snm=\"Vocal\"\nV: Ins clef=treble name=\"Ins Melody\" snm=\"Inst.\"\nK:{}\n",
            self.meter, self.unit, self.key
        );
        let moved = |notes: &[Note]| notes.iter().map(|note| Note { pitch: note.pitch + shift, ..note.clone() }).collect::<Vec<_>>();
        // часть без слов в песне со словами — это инструмент, который ведёт мелодию:
        // если отдать её голосу, слова растекутся и туда
        let wordy = self.has_words();
        let bars: Vec<(&Bar, Vec<Note>, Vec<Note>)> = self
            .active()
            .flat_map(|part| part.bars.iter().map(move |bar| (bar, sung && (part.has_words() || !wordy))))
            .map(|(bar, sung)| match (sung, bar.voice.is_empty()) {
                (true, _) => (bar, moved(&bar.voice), bar.lead.clone()),
                (false, true) => (bar, Vec::new(), bar.lead.clone()),
                (false, false) => (bar, Vec::new(), moved(&bar.voice)),
            })
            .collect();
        let mut index = 0;
        let last = self.active().count().saturating_sub(1);
        for (place, part) in self.active().enumerate() {
            out.push_str(&format!("% {}\n", if sung && wordy { part.role(place, last) } else { &part.kind }));
            for from in (0..part.bars.len()).step_by(4) {
                let range = index + from..index + (from + 4).min(part.bars.len());
                let next = |i: usize, voice: usize| bars.get(i + 1).map(|bar| if voice == 0 { bar.1.as_slice() } else { &bar.2 }).unwrap_or_default();
                let line = |voice: usize| {
                    let mut text = String::new();
                    let mut rests = 0;
                    for i in range.clone().map(Some).chain([None]) {
                        let written = i.map(|i| {
                            let chords = if voice == 0 { bars[i].0.chords.as_slice() } else { &[] };
                            let notes = if voice == 0 { &bars[i].1 } else { &bars[i].2 };
                            (!notes.is_empty() || !chords.is_empty()).then(|| self.write_bar(chords, notes, next(i, voice)))
                        });
                        if written == Some(None) {
                            rests += 1;
                            continue;
                        }
                        match std::mem::take(&mut rests) {
                            0 => {}
                            1 => text.push_str("Z|"),
                            count => text.push_str(&format!("Z{count}|")),
                        }
                        if let Some(Some(bar)) = written {
                            text.push_str(&bar);
                            text.push('|');
                        }
                    }
                    text
                };
                out.push_str(&format!("V: Vocal\n{}\nV: Ins\n{}\n", line(0), line(1)));
            }
            index += part.bars.len();
        }
        out
    }

    /// На сколько октав сдвинуть голос, чтобы его середина легла около `target`.
    fn octave_shift(&self, target: i32) -> i32 {
        let mut pitches: Vec<i32> = self.active().flat_map(|part| &part.bars).flat_map(|bar| &bar.voice).map(|note| note.pitch).collect();
        pitches.sort_unstable();
        let Some(middle) = pitches.get(pitches.len() / 2) else { return 0 };
        12 * (f64::from(target - middle) / 12.0).round() as i32
    }

    fn write_bar(&self, chords: &[(u32, String)], notes: &[Note], next: &[Note]) -> String {
        let own = key_accidentals(&self.key);
        let mut marks = own;
        let mut edges: Vec<u32> = chords.iter().map(|chord| chord.0).chain(notes.iter().flat_map(|note| [note.at, note.at + note.len])).chain([0, self.size]).collect();
        edges.sort_unstable();
        edges.dedup();
        let mut text = String::new();
        for edge in edges.windows(2).filter(|edge| edge[1] <= self.size) {
            let (from, to) = (edge[0], edge[1]);
            chords.iter().filter(|chord| chord.0 == from).for_each(|chord| text.push_str(&format!("\"{}\"", chord.1)));
            let note = notes.iter().find(|note| note.at <= from && from < note.at + note.len);
            let name = note.map_or("z".to_string(), |note| spell(note.pitch, &own, &mut marks));
            // длительность записывается только простыми долями, остальное связывается лигой
            let mut left = to - from;
            while left > 0 {
                let piece = [48, 32, 24, 16, 12, 8, 6, 4, 3, 2, 1].into_iter().find(|piece| *piece <= left).unwrap_or(1);
                left -= piece;
                let name = if piece + left < to - from { name.trim_start_matches(['^', '_', '=']) } else { &name };
                text.push_str(name);
                if piece > 1 {
                    text.push_str(&piece.to_string());
                }
                let holds = |note: &Note| {
                    left > 0 || note.at + note.len > to || (to == self.size && note.tie && next.first().is_some_and(|first| first.at == 0 && first.pitch == note.pitch))
                };
                if note.is_some_and(holds) {
                    text.push('-');
                }
            }
        }
        text
    }
}

/// Имя ноты в ABC. `marks` помнит знаки, уже поставленные в этом такте.
fn spell(pitch: i32, key: &[i32; 7], marks: &mut [i32; 7]) -> String {
    let fits = |step: &usize, accidental: i32| (SCALE[*step] + accidental - pitch).rem_euclid(12) == 0;
    let flats = key.iter().sum::<i32>() < 0;
    let (step, accidental) = (0..7)
        .find(|step| fits(step, key[*step]))
        .map(|step| (step, key[step]))
        .or_else(|| (0..7).find(|step| fits(step, 0)).map(|step| (step, 0)))
        .or_else(|| (0..7).find(|step| fits(step, if flats { -1 } else { 1 })).map(|step| (step, if flats { -1 } else { 1 })))
        .expect("у каждой высоты есть имя");
    let octave = (pitch - accidental - SCALE[step] - 60).div_euclid(12);
    let mut name = String::new();
    if marks[step] != accidental {
        marks[step] = accidental;
        name.push(match accidental { 1 => '^', -1 => '_', _ => '=' });
    }
    let letter = LETTERS.as_bytes()[step] as char;
    name.push(if octave > 0 { letter.to_ascii_lowercase() } else { letter });
    name.extend(std::iter::repeat_n('\'', (octave - 1).max(0) as usize));
    name.extend(std::iter::repeat_n(',', (-octave).max(0) as usize));
    name
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
}

/// Пауза в мелодии перед тактом `cut` и в его начале, в тактах.
fn rest_around(bars: &[Bar], cut: usize, size: u32) -> f64 {
    let end = bars[cut - 1].voice.last().map_or(0, |note| note.at + note.len).min(size);
    let begin = bars[cut].voice.first().map_or(size, |note| note.at);
    f64::from(size - end + begin) / f64::from(size)
}

/// Делит строки между частями так, чтобы слогов приходилось примерно поровну на ноты.
fn spread(lines: &[&str], parts: &mut [&mut Part]) {
    let notes: usize = parts.iter().map(|part| part.notes()).sum();
    let total: usize = lines.iter().map(|line| syllables(line)).sum();
    if notes == 0 || total == 0 {
        return;
    }
    let (mut passed, mut line, mut sung) = (0, 0, 0);
    for part in parts {
        passed += part.notes();
        let mut own = Vec::new();
        while line < lines.len() && (sung + syllables(lines[line]) / 2) * notes < passed * total {
            sung += syllables(lines[line]);
            own.push(lines[line]);
            line += 1;
        }
        part.words = own.join("\n");
    }
}

impl Part {
    fn has_words(&self) -> bool {
        !self.words.trim().is_empty()
    }

    /// Метка для модели. Куплет без слов, который ведёт инструмент, — это вступление,
    /// проигрыш или концовка.
    fn role(&self, place: usize, last: usize) -> &str {
        match (self.has_words() || self.notes() == 0, place) {
            (true, _) => &self.kind,
            (false, 0) => "intro",
            (false, place) if place == last => "outro",
            (false, _) => "interlude",
        }
    }

    /// Сколько нот поёт голос; связанные считаются за одну.
    pub fn notes(&self) -> usize {
        self.sung_in_bars().iter().sum()
    }

    /// Ноты по двутактам: обычно это одна строка текста. Счёт идёт от первого
    /// такта с голосом, а лишний такт в конце допевает последнюю строку.
    pub fn phrases(&self) -> Vec<usize> {
        let bars = self.sung_in_bars();
        let start = bars.iter().position(|count| *count > 0).unwrap_or(bars.len());
        let bars = &bars[start..];
        let mut lines: Vec<usize> = bars.chunks(2).map(|pair| pair.iter().sum()).collect();
        if bars.len() > 2 && bars.len() % 2 == 1 {
            let tail = lines.pop().unwrap_or_default();
            *lines.last_mut().unwrap() += tail;
        }
        lines.retain(|count| *count > 0);
        lines
    }

    fn sung_in_bars(&self) -> Vec<usize> {
        let held = |b: usize| {
            let (Some(last), Some(first)) = (b.checked_sub(1).and_then(|b| self.bars[b].voice.last()), self.bars[b].voice.first()) else { return 0 };
            usize::from(last.tie && first.at == 0 && last.pitch == first.pitch)
        };
        (0..self.bars.len()).map(|b| self.bars[b].voice.len() - held(b)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "X:1\nT:\nM:4/4\nL:1/16\nQ:1/4=95\nV: Vocal clef=treble name=\"Vocal Melody\" snm=\"Vocal\"\nV: Ins clef=treble name=\"Ins Melody\" snm=\"Inst.\"\nK:D\n";

    fn song(body: &str) -> Song {
        parse(&format!("{HEAD}{body}")).unwrap()
    }

    #[test]
    fn reads_notes_chords_and_drops_a_broken_bar() {
        let song = song("% intro\nV: Vocal\nz12\"D\"z4|\"D\"d'4^d'4d'8-|\nV: Ins\nZ|C4z12|\nV: Vocal\nM:3/4\n\"D\"z12|\nV: Ins\nM:3/4\nZ|\n% verse\nV: Vocal\nM:4/4\n\"D\"d'4z4\"Bm\"f=f6|Z2|\nV: Ins\nM:4/4\nZ3|\n");
        assert_eq!(song.parts.iter().map(|part| (part.kind.as_str(), part.bars.len())).collect::<Vec<_>>(), [("intro", 2), ("verse", 3)]);
        let bar = &song.parts[0].bars[1];
        // ре диез действует до конца такта, до в ре мажоре — до диез
        assert_eq!(bar.voice.iter().map(|note| (note.at, note.len, note.pitch, note.tie)).collect::<Vec<_>>(), [(0, 4, 86, false), (4, 4, 87, false), (8, 8, 87, true)]);
        assert_eq!(bar.lead[0].pitch, 61);
        let verse = &song.parts[1].bars[0];
        assert_eq!((verse.voice[1].pitch, verse.voice[2].pitch, verse.chords[1].clone()), (78, 77, (8, "Bm".to_string())));
        // запись началась с четвёртой доли, пропавший такт на 3/4 занял своё время
        let beat = 60.0 / 95.0;
        assert!(song.parts[0].bars[1].start - beat < 1e-6 && (verse.start - 8.0 * beat).abs() < 1e-6, "{}", verse.start);
    }

    #[test]
    fn written_score_reads_back_the_same() {
        let body = "% verse\nV: Vocal\n\"D\"d4d4^f2=f2e4-|\"A/C#\"e6z\"Bm\"d7c2|\"G\"z16|_b3B,,5g8|\nV: Ins\nZ3|C4z12|\n";
        let first = song(body);
        let text = first.abc(95, true, false);
        assert_eq!(parse(&text).unwrap().parts, first.parts, "{text}");
        for key in ["C", "F#m", "Eb", "Cm", "Bbm", "B"] {
            let mut other = first.clone();
            other.key = key.into();
            assert_eq!(parse(&other.abc(95, true, false)).unwrap().parts, first.parts, "{key}");
        }
    }

    #[test]
    fn instrument_takes_the_melody_over() {
        let song = song("% verse\nV: Vocal\n\"D\"d'16|\"G\"z16|\nV: Ins\nZ|D16|\n");
        let abc = song.abc(130, false, false);
        assert!(abc.contains("Q:1/4=130") && abc.contains("V: Vocal\n\"D\"z16|\"G\"z16|\nV: Ins\nd16|D16|"), "{abc}");
        assert!(song.abc(130, true, true).contains("\"D\"D16|"), "низкий голос поёт октавой ниже");
    }

    #[test]
    fn half_time_and_silent_voice_are_fixed() {
        let abc = HEAD.replace("M:4/4", "M:2/4").replace("=95", "=59") + "% verse\nV: Vocal\n\"D\"z8|\"D\"z8|\nV: Ins\nd8|A8|\n";
        let song = parse(&abc).unwrap();
        assert_eq!((song.bpm, song.size, song.meter.as_str()), (118, 16, "4/4"));
        assert_eq!(song.parts[0].bars[1].voice, [Note { at: 0, len: 16, pitch: 69, tie: false }]);
        assert!((song.parts[0].bars[1].start - 2.0 * 60.0 / 59.0).abs() < 1e-6);
    }

    #[test]
    fn long_verse_is_split_at_pauses_with_its_words() {
        let phrase = "d'4d'4f'4f'4|".repeat(8);
        let mut song = song(&format!("% verse\nV: Vocal\n{phrase}z16|{phrase}z16|{phrase}\nV: Ins\nZ26|\n"));
        song.lay_words("[Verse 1]\nраз\nдва\nтри");
        song.split_long();
        assert_eq!(song.parts.iter().map(|part| part.bars.len()).collect::<Vec<_>>(), [8, 9, 9]);
        assert_eq!(song.parts.iter().map(|part| part.words.as_str()).collect::<Vec<_>>(), ["раз", "два", "три"]);
        assert_eq!(song.lyrics(), "[Verse 1]\nраз\n\n[Verse 2]\nдва\n\n[Verse 3]\nтри");
        song.parts[1].on = false;
        assert_eq!(song.lyrics(), "[Verse 1]\nраз\n\n[Verse 2]\nтри");
        assert!((song.duration(120) - 38.0).abs() < 1e-6);
    }

    #[test]
    fn known_words_find_their_parts() {
        let line = "V: Vocal\nd'4d'4f'4f'4|d'4d'4f'4f'4|\nV: Ins\nZ2|\n";
        let body = format!("% intro\n{line}% verse\n{line}% chorus\n{line}% verse\n{line}% chorus\n{line}");
        let mut own = song(&body);
        own.lay_words("[Verse 1]\nраз\n[Chorus]\nдва\n[Verse 2]\nтри\n[Chorus]\nдва");
        assert_eq!(own.parts.iter().map(|part| part.words.as_str()).collect::<Vec<_>>(), ["", "раз", "два", "три", "два"]);
        let mut other = song(&body);
        other.lay_words("раз\nдва\nтри\nпять\nшесть");
        assert!(other.parts.iter().all(|part| !part.words.is_empty()), "слова без меток делятся поровну");
    }

    #[test]
    fn noise_is_not_a_song() {
        let head = "X:1\nM:4/4\nL:1/16\nQ:1/4=120\nK:C\n";
        assert!(parse(&format!("{head}V: Vocal\nZ4|\nV: Ins\nZ4|\n")).is_err());
        assert!(parse(&format!("{head}V: Vocal\nZ|\nV: Ins\nc4d4e4f4|\n")).is_ok(), "мелодию может вести инструмент");
    }

    #[test]
    fn lines_start_with_the_voice() {
        let phrases = |bars: &str| song(&format!("% verse\nV: Vocal\n{bars}\nV: Ins\nZ{}|\n", bars.matches('|').count())).parts[0].phrases();
        assert_eq!(phrases("z16|d4d4f4f4|d8f8|d4d4f4f4|d8f8|"), [6, 6]);
        assert_eq!(phrases("d4d4f4f4|d8f8|d4d4f4f4|d8f8|d16|"), [6, 7]);
    }

    #[test]
    fn invented_words_are_dropped() {
        let mut heard = song("% verse\nV: Vocal\nd'4d'4f'4f'4|d'4d'4f'4f'4|\nV: Ins\nZ2|\n");
        heard.parts[0].words = "Let's go".into();
        heard.forget_invented_words();
        assert_eq!(heard.parts[0].words, "");
        heard.parts[0].words = "Тихий свет над рекой".into();
        heard.forget_invented_words();
        assert_eq!(heard.parts[0].words, "Тихий свет над рекой");
    }

    #[test]
    fn tempo_of_a_score_is_read_and_changed() {
        let abc = "X:1\nQ:1/4=126\nK:C\nC4|\n";
        assert_eq!((written_tempo(abc), written_tempo("K:C\n")), (Some(126), None));
        assert_eq!(with_tempo(abc, 104), "X:1\nQ:1/4=104\nK:C\nC4|\n");
    }

    #[test]
    fn tempo_stays_recognisable() {
        let song = Song { bpm: 95, ..Song::default() };
        assert_eq!([130, 160, 82, 60, 88].map(|bpm| song.tempo(bpm)), [128, 128, 82, 76, 88]);
        assert_eq!((syllables("Тихий свет над рекою"), syllables("moon over water")), (7, 5));
        assert_eq!((key_name("F#m"), key_name("Bb")), ("F sharp minor".into(), "B flat major".into()));
    }
}
