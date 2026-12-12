//! The devotional: a Bible reading plan kept on the PC, the day's chapter shown in the window, and a
//! gentle nudge in the evening when the user has not read yet. No model request: the text comes from
//! bible-api.com, in João Ferreira de Almeida's translation (public domain), so it can be shown whole.
//!
//! What the user says, understood on the PC ("devocional", "já li", "versículo do dia", "devocional às
//! 21h", "plano salmos", "3 capítulos por dia", "onde eu parei na Bíblia?"), is in [`parse`].
//!
//! `devotional.json` (data folder) keeps the plan, where the user is in it, how many chapters a day,
//! the nudge hour, the last day read, the streak and the last day nudged.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::instant::normalize;

/// The conversation's label (a notice: said out loud, the window flashes, phones are told).
pub const CLIENT: &str = "Devocional";
/// Where the chapters come from (no key, public domain translation).
pub const BIBLE_URL: &str = "https://bible-api.com";
pub const TRANSLATION: &str = "almeida";
/// The nudge, when the user has not read by then (local hour; the user can change it).
pub const DEFAULT_HOUR: u32 = 20;
/// The user is at the PC: input this recently (seconds).
/// Without a daily reminder, the nudge comes at most once in this many days.
const NUDGE_EVERY_DAYS: i64 = 3;
pub const PRESENT_SECS: u64 = 120;
/// The longest daily portion the user can ask for.
pub const MAX_PER_DAY: u32 = 10;

/// A book: its Portuguese name (shown), its English name (the address bible-api.com reads) and its
/// number of chapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Book {
    pub pt: &'static str,
    pub en: &'static str,
    pub chapters: u32,
}

const fn book(pt: &'static str, en: &'static str, chapters: u32) -> Book {
    Book { pt, en, chapters }
}

/// The New Testament, 260 chapters.
pub const NEW_TESTAMENT: [Book; 27] = [
    book("Mateus", "matthew", 28),
    book("Marcos", "mark", 16),
    book("Lucas", "luke", 24),
    book("João", "john", 21),
    book("Atos", "acts", 28),
    book("Romanos", "romans", 16),
    book("1 Coríntios", "1 corinthians", 16),
    book("2 Coríntios", "2 corinthians", 13),
    book("Gálatas", "galatians", 6),
    book("Efésios", "ephesians", 6),
    book("Filipenses", "philippians", 4),
    book("Colossenses", "colossians", 4),
    book("1 Tessalonicenses", "1 thessalonians", 5),
    book("2 Tessalonicenses", "2 thessalonians", 3),
    book("1 Timóteo", "1 timothy", 6),
    book("2 Timóteo", "2 timothy", 4),
    book("Tito", "titus", 3),
    book("Filemom", "philemon", 1),
    book("Hebreus", "hebrews", 13),
    book("Tiago", "james", 5),
    book("1 Pedro", "1 peter", 5),
    book("2 Pedro", "2 peter", 3),
    book("1 João", "1 john", 5),
    book("2 João", "2 john", 1),
    book("3 João", "3 john", 1),
    book("Judas", "jude", 1),
    book("Apocalipse", "revelation", 22),
];
pub const PSALMS: [Book; 1] = [book("Salmos", "psalms", 150)];
pub const PROVERBS: [Book; 1] = [book("Provérbios", "proverbs", 31)];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    #[default]
    NewTestament,
    Psalms,
    Proverbs,
}

impl Plan {
    pub fn books(self) -> &'static [Book] {
        match self {
            Self::NewTestament => &NEW_TESTAMENT,
            Self::Psalms => &PSALMS,
            Self::Proverbs => &PROVERBS,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::NewTestament => "Novo Testamento",
            Self::Psalms => "Salmos",
            Self::Proverbs => "Provérbios",
        }
    }

    pub fn total(self) -> u32 {
        self.books().iter().map(|b| b.chapters).sum()
    }

    /// The chapter at `index` (0-based, wrapping at the end of the plan).
    pub fn chapter(self, index: u32) -> Chapter {
        let mut left = index % self.total();
        for book in self.books() {
            if left < book.chapters {
                return Chapter { book: *book, number: left + 1 };
            }
            left -= book.chapters;
        }
        unreachable!("the index was taken modulo the plan's total")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chapter {
    pub book: Book,
    pub number: u32,
}

impl Chapter {
    /// "Mateus 5".
    pub fn reference(&self) -> String {
        format!("{} {}", self.book.pt, self.number)
    }

    /// The path bible-api.com reads: "matthew+5".
    pub fn query(&self) -> String {
        format!("{}+{}", self.book.en.replace(' ', "+"), self.number)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct State {
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    plan: Plan,
    /// The next chapter to read, counted from the plan's start.
    #[serde(default)]
    position: u32,
    #[serde(default = "one")]
    per_day: u32,
    #[serde(default = "default_hour")]
    hour: u32,
    /// The local day number the user last read.
    #[serde(default)]
    last_read_day: Option<i64>,
    /// Days in a row read, up to the last day read.
    #[serde(default)]
    streak: u32,
    /// The local day number the nudge (or the chapter) was last shown.
    #[serde(default)]
    last_shown_day: Option<i64>,
    /// Asked for a reminder every day (\"devocional às 21h\"); otherwise it asks now and then.
    #[serde(default)]
    daily: bool,
}

fn yes() -> bool {
    true
}
fn one() -> u32 {
    1
}
fn default_hour() -> u32 {
    DEFAULT_HOUR
}

impl Default for State {
    fn default() -> Self {
        Self {
            enabled: true,
            plan: Plan::default(),
            position: 0,
            per_day: 1,
            hour: DEFAULT_HOUR,
            last_read_day: None,
            streak: 0,
            last_shown_day: None,
            daily: false,
        }
    }
}

/// What the user can say about it, understood on the PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Show today's chapters.
    Today,
    /// The user read them.
    Read,
    Verse,
    On,
    Off,
    Hour(u32),
    Plan(Plan),
    PerDay(u32),
    Where,
}

/// The sentences about the devotional. Only short sentences count: a real question about the Bible
/// ("o que significa João 3?") goes to the model.
pub fn parse(text: &str) -> Option<Order> {
    let said = normalize(text);
    let words: Vec<&str> = said.split_whitespace().collect();
    if words.is_empty() || words.len() > 9 {
        return None;
    }
    let has = |phrase: &str| said.contains(phrase);
    let devotional = has("devocional");
    let bible = has("biblia") || has("palavra") || has("leitura") || devotional;

    // On, off, the hour.
    if devotional && (has("desliga") || has("para de") || has("nao me lembra")) {
        return Some(Order::Off);
    }
    if devotional && let Some(hour) = hour_in(&words) {
        return Some(Order::Hour(hour));
    }
    if devotional && (said == "liga o devocional" || said == "ativa o devocional") {
        return Some(Order::On);
    }

    // The plan.
    if has("plano") || has("capitulos por dia") || has("capitulo por dia") {
        if has("90 dias") || has("noventa dias") {
            return Some(Order::PerDay(3));
        }
        if let Some(n) = per_day_in(&words) {
            return Some(Order::PerDay(n));
        }
        if has("salmo") {
            return Some(Order::Plan(Plan::Psalms));
        }
        if has("proverbio") {
            return Some(Order::Plan(Plan::Proverbs));
        }
        if has("novo testamento") {
            return Some(Order::Plan(Plan::NewTestament));
        }
        if has("plano de leitura") || said == "meu plano" {
            return Some(Order::Where);
        }
        return None;
    }
    if bible && (has("onde eu parei") || has("onde parei") || has("em que capitulo")) {
        return Some(Order::Where);
    }

    // The verse of the day.
    if has("versiculo do dia") || said == "versiculo" || said == "me da um versiculo" {
        return Some(Order::Verse);
    }

    // Read, or not yet.
    if has("nao li") {
        return bible.then_some(Order::Today);
    }
    let read = [
        "li a biblia",
        "li a palavra",
        "li o capitulo",
        "li os capitulos",
        "fiz o devocional",
        "fiz a leitura",
        "terminei a leitura",
        "terminei o devocional",
        "terminei o capitulo",
        "terminei de ler",
    ];
    if read.iter().any(|p| has(p)) || matches!(said.as_str(), "ja li" | "li" | "pronto ja li" | "pronto li") {
        return Some(Order::Read);
    }

    // Today's reading.
    let today = [
        "devocional",
        "leitura de hoje",
        "capitulo de hoje",
        "abre a biblia",
        "le a biblia",
        "ler a biblia",
        "leitura biblica",
        "le a palavra",
        "ler a palavra",
        "bora ler",
    ];
    if today.iter().any(|p| has(p)) {
        return Some(Order::Today);
    }
    None
}

/// "às 21h", "as 21", "as 21 horas", "21h" → 21.
fn hour_in(words: &[&str]) -> Option<u32> {
    let number = |w: &str| w.trim_end_matches('h').parse::<u32>().ok().filter(|h| *h < 24);
    for (i, word) in words.iter().enumerate() {
        if *word == "as"
            && let Some(next) = words.get(i + 1)
            && let Some(h) = number(next)
        {
            return Some(h);
        }
        if word.ends_with('h')
            && word.len() > 1
            && let Some(h) = number(word)
        {
            return Some(h);
        }
    }
    None
}

/// "3 capitulos por dia", "um capitulo por dia" → 3, 1.
fn per_day_in(words: &[&str]) -> Option<u32> {
    let at = words.iter().position(|w| w.starts_with("capitulo"))?;
    let before = words.get(at.checked_sub(1)?)?;
    let n = match *before {
        "um" | "uma" => 1,
        "dois" | "duas" => 2,
        "tres" => 3,
        "quatro" => 4,
        "cinco" => 5,
        other => other.parse().ok()?,
    };
    (1..=MAX_PER_DAY).contains(&n).then_some(n)
}

/// Verses for the verse of the day: (reference shown, query for bible-api.com).
pub const VERSES: [(&str, &str); 40] = [
    ("João 3:16", "john+3:16"),
    ("Salmos 23:1", "psalms+23:1"),
    ("Filipenses 4:13", "philippians+4:13"),
    ("Provérbios 3:5-6", "proverbs+3:5-6"),
    ("Isaías 41:10", "isaiah+41:10"),
    ("Jeremias 29:11", "jeremiah+29:11"),
    ("Romanos 8:28", "romans+8:28"),
    ("Mateus 11:28", "matthew+11:28"),
    ("Josué 1:9", "joshua+1:9"),
    ("Salmos 46:1", "psalms+46:1"),
    ("2 Timóteo 1:7", "2+timothy+1:7"),
    ("Mateus 6:33", "matthew+6:33"),
    ("Romanos 12:2", "romans+12:2"),
    ("Gálatas 5:22-23", "galatians+5:22-23"),
    ("1 Coríntios 13:4", "1+corinthians+13:4"),
    ("Salmos 119:105", "psalms+119:105"),
    ("Hebreus 11:1", "hebrews+11:1"),
    ("Tiago 1:5", "james+1:5"),
    ("1 Pedro 5:7", "1+peter+5:7"),
    ("Lamentações 3:22-23", "lamentations+3:22-23"),
    ("Isaías 40:31", "isaiah+40:31"),
    ("Salmos 37:5", "psalms+37:5"),
    ("Provérbios 16:3", "proverbs+16:3"),
    ("Mateus 5:16", "matthew+5:16"),
    ("João 14:6", "john+14:6"),
    ("João 16:33", "john+16:33"),
    ("Romanos 5:8", "romans+5:8"),
    ("Efésios 2:8", "ephesians+2:8"),
    ("Colossenses 3:23", "colossians+3:23"),
    ("Filipenses 4:6-7", "philippians+4:6-7"),
    ("Salmos 121:1-2", "psalms+121:1-2"),
    ("Miquéias 6:8", "micah+6:8"),
    ("Hebreus 12:1-2", "hebrews+12:1-2"),
    ("1 João 4:19", "1+john+4:19"),
    ("Salmos 27:1", "psalms+27:1"),
    ("Provérbios 4:23", "proverbs+4:23"),
    ("Mateus 28:20", "matthew+28:20"),
    ("Salmos 34:8", "psalms+34:8"),
    ("2 Coríntios 5:17", "2+corinthians+5:17"),
    ("Josué 24:15", "joshua+24:15"),
];

/// The verse of the local day `day` (a day number): the same all day, another tomorrow.
pub fn verse_of(day: i64) -> (&'static str, &'static str) {
    VERSES[usize::try_from(day.rem_euclid(VERSES.len() as i64)).unwrap_or(0)]
}

/// Verses from bible-api.com's answer, as "**16** text" lines; `None` when it holds none.
pub fn verses_from(json: &Value) -> Option<Vec<(u32, String)>> {
    let verses = json["verses"].as_array()?;
    let out: Vec<(u32, String)> = verses
        .iter()
        .filter_map(|v| {
            let n = u32::try_from(v["verse"].as_u64()?).ok()?;
            let text = v["text"].as_str()?.split_whitespace().collect::<Vec<_>>().join(" ");
            (!text.is_empty()).then_some((n, text))
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

pub struct Devotional {
    path: PathBuf,
    state: Mutex<State>,
    http: reqwest::Client,
    url: String,
}

impl Devotional {
    pub fn open(path: PathBuf) -> Self {
        Self::with_url(path, BIBLE_URL)
    }

    pub fn with_url(path: PathBuf, url: &str) -> Self {
        let state = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build().unwrap_or_default();
        Self { path, state: Mutex::new(state), http, url: url.trim_end_matches('/').to_string() }
    }

    fn save(&self, state: &State) {
        if let Ok(text) = serde_json::to_string_pretty(state)
            && let Err(e) = aureola_core::fs::atomic_write(&self.path, text.as_bytes())
        {
            tracing::warn!("could not save {}: {e}", self.path.display());
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("devotional lock")
    }

    /// Today's chapters: the next ones in the plan.
    pub fn portion(&self) -> Vec<Chapter> {
        let state = self.lock();
        (0..state.per_day).map(|i| state.plan.chapter(state.position + i)).collect()
    }

    fn read_today(&self, day: i64) -> bool {
        self.lock().last_read_day == Some(day)
    }

    /// Whether to nudge: on, from the chosen hour, not read today, the user at the PC; every day if they
    /// asked for it, otherwise only every few days, so it asks now and then and never insists.
    pub fn due(&self, now: i64, offset: i64, idle: Option<u64>) -> bool {
        let state = self.lock();
        let local = now + offset;
        let day = local.div_euclid(86_400);
        state.enabled
            && local.rem_euclid(86_400) / 3600 >= i64::from(state.hour)
            && state.last_read_day != Some(day)
            && state.last_shown_day.is_none_or(|shown| day - shown >= if state.daily { 1 } else { NUDGE_EVERY_DAYS })
            && idle.is_some_and(|secs| secs <= PRESENT_SECS)
    }

    /// Shown today: no nudge until tomorrow.
    pub fn mark_shown(&self, now: i64, offset: i64) {
        let mut state = self.lock();
        state.last_shown_day = Some((now + offset).div_euclid(86_400));
        self.save(&state);
    }

    /// The user read today's chapters: the plan moves on; the answer.
    pub fn mark_read(&self, now: i64, offset: i64) -> String {
        let day = (now + offset).div_euclid(86_400);
        let mut state = self.lock();
        if state.last_read_day == Some(day) {
            let next = state.plan.chapter(state.position).reference();
            return format!("Já marquei a leitura de hoje. Amanhã seguimos em {next}.");
        }
        let read: Vec<String> =
            (0..state.per_day).map(|i| state.plan.chapter(state.position + i).reference()).collect();
        state.streak = if state.last_read_day == Some(day - 1) { state.streak + 1 } else { 1 };
        state.last_read_day = Some(day);
        state.last_shown_day = Some(day);
        let total = state.plan.total();
        let before = state.position;
        state.position = (state.position + state.per_day) % total;
        let finished = state.position < before || state.position == 0;
        let next = state.plan.chapter(state.position).reference();
        let streak = match state.streak {
            1 => String::new(),
            n => format!(" São {n} dias seguidos lendo a Bíblia."),
        };
        let plan = state.plan.name();
        self.save(&state);
        if finished {
            return format!(
                "Boa! Você terminou {plan} inteiro!{streak} Amanhã recomeçamos em {next}, ou \
                 escolha outro plano (\"plano salmos\", \"plano provérbios\", \"plano novo testamento\")."
            );
        }
        format!("Boa! Marquei {} como lido.{streak} Amanhã: {next}.", read.join(", "))
    }

    /// Where the user is in the plan.
    pub fn describe(&self) -> String {
        let state = self.lock();
        let total = state.plan.total();
        let done = state.position;
        let percent = done * 100 / total;
        let left = (total - done).div_ceil(state.per_day);
        let per_day = match state.per_day {
            1 => "1 capítulo por dia".to_string(),
            n => format!("{n} capítulos por dia"),
        };
        format!(
            "Plano: {} ({per_day}). Você está em {} ({done} de {total} capítulos, {percent}%). Faltam uns {left} dias. \
             Lembrete do devocional às {}h{}.",
            state.plan.name(),
            state.plan.chapter(state.position).reference(),
            state.hour,
            if state.enabled { "" } else { " (desligado)" }
        )
    }

    /// The orders that need no Bible text, done; the answer. `None` for those that do.
    pub fn apply(&self, order: &Order) -> Option<String> {
        let mut state = self.lock();
        let answer = match order {
            Order::On => {
                state.enabled = true;
                state.daily = true;
                format!("Combinado: todo dia às {}h, se você ainda não tiver lido, eu te lembro.", state.hour)
            }
            Order::Off => {
                state.enabled = false;
                state.daily = false;
                "Tudo bem, desliguei o lembrete do devocional. Quando quiser, é só dizer \"devocional\".".to_string()
            }
            Order::Hour(hour) => {
                state.enabled = true;
                state.hour = *hour;
                state.daily = true;
                format!("Fechado: todo dia às {hour}h, se você ainda não tiver lido, eu te lembro.")
            }
            Order::Plan(plan) => {
                if state.plan != *plan {
                    state.plan = *plan;
                    state.position = 0;
                }
                format!(
                    "Plano trocado para {}. Começamos em {}.",
                    plan.name(),
                    plan.chapter(state.position).reference()
                )
            }
            Order::PerDay(n) => {
                state.per_day = *n;
                let days = (state.plan.total() - state.position).div_ceil(*n);
                format!(
                    "Agora são {n} capítulo(s) por dia. Nesse ritmo, {} termina em uns {days} dias.",
                    state.plan.name()
                )
            }
            Order::Today | Order::Read | Order::Verse | Order::Where => return None,
        };
        self.save(&state);
        Some(answer)
    }

    /// One chapter's text, as Markdown; `None` when the site could not be reached.
    pub async fn chapter_text(&self, chapter: &Chapter) -> Option<String> {
        let json = self.fetch(&chapter.query()).await?;
        let verses = verses_from(&json)?;
        let mut out = format!("### {}\n\n", chapter.reference());
        for (n, text) in verses {
            out.push_str(&format!("**{n}** {text}\n"));
        }
        Some(out)
    }

    async fn fetch(&self, query: &str) -> Option<Value> {
        let url = format!("{}/{}?translation={TRANSLATION}", self.url, query);
        let response = self.http.get(&url).send().await.ok()?.error_for_status().ok()?;
        serde_json::from_str(&response.text().await.ok()?).ok()
    }

    /// Today's reading, whole: the chapters, then a word to meditate on and how to mark it read.
    pub async fn today(&self, now: i64, offset: i64) -> String {
        let day = (now + offset).div_euclid(86_400);
        let already = self.read_today(day);
        self.mark_shown(now, offset);
        let portion = self.portion();
        let names: Vec<String> = portion.iter().map(Chapter::reference).collect();
        let mut out = if already {
            format!("Você já leu hoje. Se quiser adiantar, aqui vai {}:\n\n", names.join(", "))
        } else {
            format!("Bora lá. Hoje é {}:\n\n", names.join(", "))
        };
        let mut missing = Vec::new();
        for chapter in &portion {
            match self.chapter_text(chapter).await {
                Some(text) => {
                    out.push_str(&text);
                    out.push('\n');
                }
                None => missing.push(chapter.reference()),
            }
        }
        if !missing.is_empty() {
            out.push_str(&format!(
                "Não consegui buscar o texto de {} agora (sem internet?). Abre a sua Bíblia nesse capítulo que a gente \
                 segue junto.\n\n",
                missing.join(", ")
            ));
        }
        out.push_str(&meditation(day));
        out.push_str("\n\nQuando terminar, me diz \"já li\" que eu marco aqui. Se quiser, a gente ora junto no final.");
        out
    }

    /// The verse of the day, with its text when the site answers.
    pub async fn verse(&self, day: i64) -> String {
        let (reference, query) = verse_of(day);
        let text = match self.fetch(query).await.as_ref().and_then(verses_from) {
            Some(verses) => verses.into_iter().map(|(_, t)| t).collect::<Vec<_>>().join(" "),
            None => return format!("Versículo do dia: {reference}. Abre aí na sua Bíblia!"),
        };
        format!("“{text}” ({reference})")
    }

    /// The nudge: a light question, with the chapter only a word away.
    pub fn nudge(&self) -> String {
        let state = self.lock();
        let next = state.plan.chapter(state.position).reference();
        let mut out = String::from("E aí, conseguiu ler a Bíblia hoje?");
        if state.streak > 1 && state.last_read_day.is_some() {
            out.push_str(&format!(" Você vinha de {} dias seguidos.", state.streak));
        }
        out.push_str(&format!(" Se quiser, diga \"devocional\" que eu abro {next} aqui."));
        out
    }
}

/// A question to meditate on, a different one each day.
pub fn meditation(day: i64) -> String {
    const QUESTIONS: [&str; 7] = [
        "O que esse texto mostra sobre quem Deus é?",
        "Tem alguma promessa aqui pra você guardar hoje?",
        "Tem algo nesse texto que Deus está te chamando a mudar?",
        "Qual versículo mais falou com você? Que tal decorar ele hoje?",
        "Por quem você pode orar depois dessa leitura?",
        "Como dá pra viver isso ainda hoje, na prática?",
        "Pelo que esse capítulo te faz agradecer a Deus?",
    ];
    let q = QUESTIONS[usize::try_from(day.rem_euclid(QUESTIONS.len() as i64)).unwrap_or(0)];
    format!("**Pra meditar:** {q}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plans_count_and_walk_their_chapters() {
        assert_eq!(Plan::NewTestament.total(), 260);
        assert_eq!(Plan::Psalms.total(), 150);
        assert_eq!(Plan::Proverbs.total(), 31);
        assert_eq!(Plan::NewTestament.chapter(0).reference(), "Mateus 1");
        assert_eq!(Plan::NewTestament.chapter(28).reference(), "Marcos 1");
        assert_eq!(Plan::NewTestament.chapter(259).reference(), "Apocalipse 22");
        assert_eq!(Plan::NewTestament.chapter(260).reference(), "Mateus 1");
        assert_eq!(Plan::NewTestament.chapter(108).query(), "acts+20");
        assert_eq!(Plan::NewTestament.chapter(117).query(), "romans+1");
        assert_eq!(Plan::NewTestament.chapter(133).query(), "1+corinthians+1");
    }

    #[test]
    fn understands_what_the_user_says() {
        assert_eq!(parse("Auréola, devocional"), Some(Order::Today));
        assert_eq!(parse("bora fazer o devocional?"), Some(Order::Today));
        assert_eq!(parse("abre a Bíblia pra mim"), Some(Order::Today));
        assert_eq!(parse("ainda não li a Bíblia hoje"), Some(Order::Today));
        assert_eq!(parse("Já li a Bíblia hoje!"), Some(Order::Read));
        assert_eq!(parse("já li"), Some(Order::Read));
        assert_eq!(parse("terminei o capítulo"), Some(Order::Read));
        assert_eq!(parse("versículo do dia"), Some(Order::Verse));
        assert_eq!(parse("desliga o devocional"), Some(Order::Off));
        assert_eq!(parse("liga o devocional"), Some(Order::On));
        assert_eq!(parse("me lembra do devocional às 21h"), Some(Order::Hour(21)));
        assert_eq!(parse("devocional as 7"), Some(Order::Hour(7)));
        assert_eq!(parse("plano de leitura dos salmos"), Some(Order::Plan(Plan::Psalms)));
        assert_eq!(parse("plano de 90 dias"), Some(Order::PerDay(3)));
        assert_eq!(parse("quero 2 capítulos por dia"), Some(Order::PerDay(2)));
        assert_eq!(parse("um capítulo por dia"), Some(Order::PerDay(1)));
        assert_eq!(parse("qual é o meu plano de leitura?"), Some(Order::Where));
        assert_eq!(parse("onde eu parei na Bíblia?"), Some(Order::Where));
        // Real questions go to the model.
        assert_eq!(parse("o que significa João 3:16?"), None);
        assert_eq!(parse("volume 30"), None);
        assert_eq!(parse("me explica a diferença entre o velho e o novo testamento na bíblia por favor"), None);
    }

    #[test]
    fn reading_moves_the_plan_and_counts_the_streak() {
        let dir = tempfile::tempdir().unwrap();
        let d = Devotional::open(dir.path().join("devotional.json"));
        let day = 20_000 * 86_400;
        assert_eq!(d.portion()[0].reference(), "Mateus 1");
        assert!(d.mark_read(day, 0).contains("Marquei Mateus 1 como lido"));
        assert!(d.mark_read(day + 60, 0).contains("Já marquei"));
        let second = d.mark_read(day + 86_400, 0);
        assert!(second.contains("Mateus 2") && second.contains("2 dias seguidos"), "{second}");
        // Kept across launches.
        let again = Devotional::open(dir.path().join("devotional.json"));
        assert_eq!(again.portion()[0].reference(), "Mateus 3");
        assert!(again.apply(&Order::PerDay(3)).is_some());
        assert_eq!(again.portion().len(), 3);
    }

    #[test]
    fn nudges_once_in_the_evening_when_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let d = Devotional::open(dir.path().join("devotional.json"));
        let midnight = 20_000 * 86_400;
        assert!(!d.due(midnight + 19 * 3600, 0, Some(5)), "before the hour");
        assert!(!d.due(midnight + 20 * 3600, 0, None), "away from the PC");
        assert!(d.due(midnight + 20 * 3600, 0, Some(5)));
        d.mark_shown(midnight + 20 * 3600, 0);
        assert!(!d.due(midnight + 21 * 3600, 0, Some(5)), "once a day");
        assert!(!d.due(midnight + 86_400 + 21 * 3600, 0, Some(5)), "now and then, not every day");
        assert!(d.due(midnight + 3 * 86_400 + 21 * 3600, 0, Some(5)));
        d.apply(&Order::Hour(20));
        d.mark_shown(midnight + 3 * 86_400 + 21 * 3600, 0);
        assert!(d.due(midnight + 4 * 86_400 + 21 * 3600, 0, Some(5)), "every day when asked");
        d.apply(&Order::Off);
        assert!(!d.due(midnight + 86_400 + 21 * 3600, 0, Some(5)), "off");
    }

    #[test]
    fn reads_the_sites_verses() {
        let json = json!({"reference": "John 3:16", "verses": [
            {"book_name": "João", "chapter": 3, "verse": 16, "text": "Porque Deus amou o mundo\n de tal maneira "}
        ]});
        assert_eq!(verses_from(&json), Some(vec![(16, "Porque Deus amou o mundo de tal maneira".to_string())]));
        assert_eq!(verses_from(&json!({"error": "not found"})), None);
    }

    #[test]
    fn verse_and_meditation_change_by_day() {
        assert_ne!(verse_of(1), verse_of(2));
        assert_eq!(verse_of(5), verse_of(5 + VERSES.len() as i64));
        assert!(meditation(3).starts_with("**Pra meditar:**"));
    }
}
