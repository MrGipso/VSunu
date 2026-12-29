//! Слова песни от Whisper во встроенном движке: слова со временем
//! собираются в строки, строки раскладываются по частям песни.

use crate::score::Song;
use serde_json::Value;

/// Whisper подписывает так места, где слов нет.
const INVENTED: [&str; 19] = [
    "субтитр", "dimatorzok", "продолжение следует", "редактор", "корректор", "спасибо за просмотр", "дякую за перегляд", "подписывайтесь", "subtitle", "amara", "untertitel", "sous-titr", "suscríbete",
    "sottotitoli", "choir sings", "music playing", "for watching", "antarctica films", "音楽",
];
/// Пауза, после которой начинается новая строка.
const PAUSE: f64 = 1.0;
/// То же, когда строки и так видны по заглавным буквам.
const LONG_PAUSE: f64 = 5.0;
const LONG_LINE: usize = 11;
/// Строка может начаться чуть раньше своей части или закончиться чуть позже.
const NEAR: f64 = 3.0;
/// Столько слов должно прозвучать в части без голоса, чтобы им поверить.
const MANY_WORDS: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    /// Начало и середина строки в секундах записи.
    pub start: f64,
    pub middle: f64,
}

/// Слова из ответа движка.
pub fn words(reply: &Value) -> Vec<Word> {
    let rate = reply["sample_rate"].as_f64().filter(|rate| *rate > 0.0).unwrap_or(16000.0);
    let time = |word: &Value, name: &str| word[name].as_f64().unwrap_or(0.0) / rate;
    let words = reply["words"].as_array().into_iter().flatten();
    let words: Vec<Word> = words
        .filter_map(|word| Some(Word { text: word["word"].as_str()?.trim().to_string(), start: time(word, "start_sample"), end: time(word, "end_sample") }))
        .filter(|word| !word.text.is_empty())
        .collect();
    unstick(words)
}

fn bare(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()
}

/// «О-о-о-о» и одно слово много раз подряд — это не слова, а сбой.
fn unstick(words: Vec<Word>) -> Vec<Word> {
    let mut clean: Vec<Word> = Vec::with_capacity(words.len());
    for group in words.chunk_by(|a, b| bare(&a.text) == bare(&b.text)) {
        if group.len() < 6 {
            clean.extend_from_slice(group);
        }
    }
    clean
}

/// Собирает строки. Обычно Whisper начинает каждую с большой буквы; если нет,
/// строки делятся по паузам. Конец слова он отмечает неточно, поэтому пауза
/// считается от начала до начала.
pub fn lines(words: &[Word]) -> Vec<Line> {
    let capital = |word: &Word| word.text.chars().next().is_some_and(char::is_uppercase) && !matches!(word.text.as_str(), "I" | "I'm" | "I'll" | "I've" | "I'd");
    let capitals = words.iter().filter(|word| capital(word)).count();
    // больше 40 % — это немецкий, там с большой буквы каждое существительное
    let by_capitals = capitals * 12 >= words.len() && capitals * 5 < words.len() * 2;
    let mut gaps: Vec<f64> = words.windows(2).map(|pair| pair[1].start - pair[0].start).collect();
    gaps.sort_by(f64::total_cmp);
    let usual = gaps.get(gaps.len() / 2).copied().unwrap_or(0.0);
    let pause = if by_capitals { LONG_PAUSE } else { PAUSE.max(usual * 2.2) };
    let mut groups: Vec<Vec<&Word>> = Vec::new();
    for word in words {
        let new = groups.last().is_none_or(|line| {
            let last = line[line.len() - 1];
            let phrase = last.text.ends_with(['.', ',', '!', '?', '…', ';', ':']) && line.len() > 2;
            phrase || by_capitals && capital(word) || word.start - last.start > pause || line.len() >= LONG_LINE
        });
        if new {
            groups.push(Vec::new());
        }
        groups.last_mut().unwrap().push(word);
    }
    let lines: Vec<Line> = groups
        .into_iter()
        .map(|line| {
            let text = line.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ");
            Line { text: text.trim_end_matches([',', '.', ';', ':']).to_string(), start: line[0].start, middle: (line[0].start + line[line.len() - 1].end) / 2.0 }
        })
        .collect();
    let real = |line: &Line| {
        let text = line.text.to_lowercase();
        let only_music = text.split_whitespace().all(|word| matches!(bare(word).as_str(), "музыка" | "музика" | "musik" | "music" | "música" | "musique" | "аплодисменты"));
        line.text.chars().any(char::is_alphabetic) && !only_music && !INVENTED.iter().any(|sign| text.contains(sign))
    };
    // одна строка снова и снова — тоже выдумка
    lines.chunk_by(|a, b| bare(&a.text) == bare(&b.text)).filter(|group| group.len() < 4).flatten().filter(|line| real(line)).cloned().collect()
}

/// Пишет строки в те части, где они звучат. Там, где голоса в нотах нет, пара
/// случайных слов — обычно выдумка, а несколько строк — настоящее пение.
pub fn lay(song: &mut Song, lines: &[Line]) {
    song.parts.iter_mut().for_each(|part| part.words.clear());
    let inside = |span: &(usize, f64, f64)| lines.iter().filter(|line| (span.1..span.2).contains(&line.middle)).collect::<Vec<_>>();
    let many = |heard: &[&Line]| heard.len() > 1 && heard.iter().map(|line| line.text.split_whitespace().count()).sum::<usize>() >= MANY_WORDS;
    // с конца, чтобы новые части не сбивали номера
    for span in song.spans().iter().rev().filter(|span| song.parts[span.0].notes() == 0).cloned().collect::<Vec<_>>() {
        let heard = inside(&span);
        if many(&heard) {
            let last = heard[heard.len() - 1];
            song.give_voice(span.0, heard[0].start, last.middle * 2.0 - last.start);
        }
    }
    let spans: Vec<(usize, f64, f64)> = song.spans().into_iter().filter(|span| song.parts[span.0].notes() > 0 || many(&inside(span))).collect();
    for line in lines {
        let away = |span: &&(usize, f64, f64)| (span.1 - line.middle).max(line.middle - span.2).max(0.0);
        let Some(span) = spans.iter().min_by(|a, b| away(a).total_cmp(&away(b))).filter(|span| away(span) < NEAR) else { continue };
        let words = &mut song.parts[span.0].words;
        if !words.is_empty() {
            words.push('\n');
        }
        words.push_str(&line.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sung(text: &str, start: f64) -> Vec<Word> {
        text.split(' ').enumerate().map(|(i, word)| Word { text: word.into(), start: start + i as f64 * 0.4, end: start + i as f64 * 0.4 + 0.3 }).collect()
    }

    fn texts(words: &[Word]) -> Vec<String> {
        lines(words).into_iter().map(|line| line.text).collect()
    }

    #[test]
    fn reply_becomes_words() {
        let reply = json!({"sample_rate": 48000, "words": [{"word": " Тихий", "start_sample": 48000, "end_sample": 72000}, {"word": ""}]});
        assert_eq!(words(&reply), [Word { text: "Тихий".into(), start: 1.0, end: 1.5 }]);
        assert!(words(&json!({})).is_empty());
    }

    #[test]
    fn words_are_split_into_lines() {
        assert_eq!(texts(&sung("Тихий свет над рекою Снова нас зовет домой", 0.0)), ["Тихий свет над рекою", "Снова нас зовет домой"]);
        assert_eq!(texts(&sung("la mañana está en el río, todos vuelven al hogar.", 0.0)), ["la mañana está en el río", "todos vuelven al hogar"]);
        // немецкие существительные строку не рвут, пауза рвёт
        let mut german = sung("Morgenlicht liegt auf dem Wasser", 0.0);
        german.extend(sung("Alle Boote Kehren heim", 4.0));
        assert_eq!(texts(&german), ["Morgenlicht liegt auf dem Wasser", "Alle Boote Kehren heim"]);

        // слово тянется долго, а конец отмечен сразу после начала
        let slow = |text: &str, start: f64| sung(text, 0.0).into_iter().map(|word| Word { start: start + word.start * 3.0, end: start + word.start * 3.0, ..word }).collect::<Vec<_>>();
        let mut song = slow("Тихий свет над рекою поздней", 0.0);
        song.extend(slow("Снова нас зовет домой", 7.0));
        song.extend(slow("В небе синем над старой крышей", 13.0));
        assert_eq!(texts(&song), ["Тихий свет над рекою поздней", "Снова нас зовет домой", "В небе синем над старой крышей"]);
    }

    #[test]
    fn invented_text_is_dropped() {
        assert!(texts(&sung("Субтитры сделал DimaTorzok", 0.0)).is_empty());
        assert!(texts(&sung("Музыка Музыка", 0.0)).is_empty());
        let reply = json!({"sample_rate": 1, "words": (0..8).map(|i| json!({"word": "мама", "start_sample": i, "end_sample": i})).collect::<Vec<_>>()});
        assert!(words(&reply).is_empty());
    }

    #[test]
    fn lines_go_to_the_parts_where_they_sound() {
        let abc = "X:1\nM:4/4\nL:1/16\nQ:1/4=120\nK:D\n% verse\nV: Vocal\nd4d4f4f4|d4d4f4f4|\nV: Ins\nZ2|\n% interlude\nV: Vocal\nZ4|\nV: Ins\nd4d4d4d4|Z3|\n% chorus\nV: Vocal\na8a8|a8a8|\nV: Ins\nZ2|\n";
        let mut song = crate::score::parse(abc).unwrap();
        let at = |text: &str, middle: f64| Line { text: text.into(), start: middle - 0.5, middle };
        lay(&mut song, &[at("первая", 1.0), at("вторая", 3.0), at("лишняя", 8.0), at("припев", 13.0)]);
        let words: Vec<&str> = song.parts.iter().map(|part| part.words.as_str()).collect();
        assert_eq!(words, ["первая\nвторая", "", "припев"]);
    }

    #[test]
    fn singing_over_an_instrument_gets_its_own_part() {
        // вступление играет инструмент, потом куплет, а конец спет без нот голоса
        let abc = "X:1\nM:4/4\nL:1/16\nQ:1/4=120\nK:D\n% verse\nV: Vocal\nd4d4f4f4|d4d4f4f4|\nV: Ins\nZ2|\n% chorus\nV: Vocal\nd4d4f4f4|d4d4f4f4|\nV: Ins\nZ2|\n% outro\nV: Vocal\nZ5|\nV: Ins\nd'4d'4d'4d'4|d'4d'4d'4d'4|d'16|d'16|d'16|\n";
        let mut song = crate::score::parse(abc).unwrap();
        let line = |text: &str, start: f64, middle: f64| Line { text: text.into(), start, middle };
        let heard = [line("Тихий свет над рекой", 4.2, 5.0), line("раз два три четыре", 8.2, 9.0), line("пять шесть семь восемь", 10.2, 11.0)];
        lay(&mut song, &heard);
        let parts: Vec<(&str, usize, usize)> = song.parts.iter().map(|part| (part.words.as_str(), part.bars.len(), part.notes())).collect();
        assert_eq!(parts, [("", 2, 8), ("Тихий свет над рекой", 2, 8), ("раз два три четыре\nпять шесть семь восемь", 2, 8), ("", 3, 0)]);
        assert_eq!(song.parts[2].bars[0].voice[0].pitch, song.parts[1].bars[0].voice[0].pitch);
        assert_eq!(song.lyrics(), "[Intro]\n\n[Chorus]\nТихий свет над рекой\n\n[Verse 1]\nраз два три четыре\nпять шесть семь восемь\n\n[Outro]\n");
        let score = song.abc(120, true, false);
        assert!(score.contains("% intro\nV: Vocal\nZ2|\nV: Ins\n"), "{score}");

        // пара слов поверх инструмента — выдумка
        lay(&mut song, &[line("Тихий свет над рекой", 4.2, 5.0), line("ага", 13.0, 13.2)]);
        assert_eq!(song.parts[3].words, "");
    }
}
