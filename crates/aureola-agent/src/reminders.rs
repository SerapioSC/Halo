//! Reminders and scheduled tasks: "me lembra às 18h de ligar pro João", "todo dia às 8h me dá um
//! resumo do dia".
//!
//! Aureola keeps the list (`reminders.json`) and fires them while it runs (the daemon ticks
//! [`crate::Agent::fire_due`]). For when Aureola is closed, a [`Waker`] (the app's: Windows' Task
//! Scheduler) starts Aureola at each reminder's next time. `Lembretes.md` in the vault mirrors the list.
//!
//! Two kinds: `say` (Aureola says the text; no request) and `ask` (the text goes to the model as a
//! message at that time).

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aureola_core::time::{civil_from_days, days_from_civil};
use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::instant::normalize;

/// The label of a run a reminder starts (the window shows it as another program's).
pub const CLIENT: &str = "Lembrete";
/// The model name such runs show when Aureola answers by itself.
pub const MODEL: &str = "lembrete";
/// A reminder this late (Aureola was closed, the PC asleep) is said as missed.
pub const LATE_SECS: i64 = 120;
const DAY: i64 = 86_400;
const WEEKDAYS: [&str; 7] = ["segunda", "terça", "quarta", "quinta", "sexta", "sábado", "domingo"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Aureola says the text.
    Say,
    /// The text goes to the model as a message.
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    Once,
    Daily,
    /// Monday to Friday.
    Weekdays,
    /// One day of the week, Monday = 0.
    Weekly(u8),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reminder {
    pub id: String,
    pub text: String,
    pub kind: Kind,
    pub repeat: Repeat,
    pub hour: u32,
    pub minute: u32,
    /// When it fires next (unix seconds).
    pub next: i64,
}

/// A reminder before it has an id.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub text: String,
    pub kind: Kind,
    pub repeat: Repeat,
    pub hour: u32,
    pub minute: u32,
    pub next: i64,
}

/// What a sentence asks about reminders.
#[derive(Debug, Clone, PartialEq)]
pub enum Order {
    Add(Draft),
    List,
    /// Cancel the reminder whose text has these words.
    Cancel(String),
}

/// Starts Aureola at a reminder's time when it is closed (the app's: Windows' Task Scheduler).
pub trait Waker: Send + Sync {
    /// Wake Aureola at `local` ("YYYY-MM-DDTHH:MM:SS", local time) for reminder `id`.
    fn set(&self, id: &str, local: &str);
    fn clear(&self, id: &str);
    /// Removes the wake-ups of reminders that are not in `ids`.
    fn keep_only(&self, ids: &[String]);
}

/// The local time zone's offset from UTC, in seconds (asked each time: it may change).
pub type Offset = Arc<dyn Fn() -> i64 + Send + Sync>;

// ---- local time ----

/// Days since 1970-01-01 of a moment, in local time.
fn local_day(unix: i64, offset: i64) -> i64 {
    (unix + offset).div_euclid(DAY)
}

/// Monday = 0.
fn weekday(day: i64) -> u8 {
    // 1970-01-01 was a Thursday.
    u8::try_from((day + 3).rem_euclid(7)).unwrap_or(0)
}

fn allowed(repeat: Repeat, day: i64) -> bool {
    match repeat {
        Repeat::Once | Repeat::Daily => true,
        Repeat::Weekdays => weekday(day) < 5,
        Repeat::Weekly(wanted) => weekday(day) == wanted,
    }
}

fn at(day: i64, hour: u32, minute: u32, offset: i64) -> i64 {
    day * DAY + i64::from(hour) * 3600 + i64::from(minute) * 60 - offset
}

/// The first moment after `after` at hour:minute (local) on a day the repeat allows.
pub fn next_time(repeat: Repeat, hour: u32, minute: u32, after: i64, offset: i64) -> i64 {
    let today = local_day(after, offset);
    (0..9)
        .map(|d| today + d)
        .filter(|&day| allowed(repeat, day))
        .map(|day| at(day, hour, minute, offset))
        .find(|&t| t > after)
        .unwrap_or_else(|| at(today + 1, hour, minute, offset))
}

/// "YYYY-MM-DDTHH:MM:SS", local.
pub fn local_iso(unix: i64, offset: i64) -> String {
    let local = unix + offset;
    let (y, m, d) = civil_from_days(local.div_euclid(DAY));
    let secs = local.rem_euclid(DAY);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60)
}

fn clock(hour: u32, minute: u32) -> String {
    format!("{hour:02}:{minute:02}")
}

/// When it fires, said from `now`: "hoje às 18:00", "amanhã às 09:00", "todo dia às 08:00"…
pub fn when(reminder: &Reminder, now: i64, offset: i64) -> String {
    let time = clock(reminder.hour, reminder.minute);
    match reminder.repeat {
        Repeat::Daily => format!("todo dia às {time}"),
        Repeat::Weekdays => format!("de segunda a sexta às {time}"),
        Repeat::Weekly(day) => {
            let name = WEEKDAYS[usize::from(day.min(6))];
            let every = if day >= 5 { "todo" } else { "toda" };
            format!("{every} {name} às {time}")
        }
        Repeat::Once => {
            let days = local_day(reminder.next, offset) - local_day(now, offset);
            match days {
                0 => format!("hoje às {time}"),
                1 => format!("amanhã às {time}"),
                _ => {
                    let (_, m, d) = civil_from_days(local_day(reminder.next, offset));
                    format!("dia {d:02}/{m:02} às {time}")
                }
            }
        }
    }
}

/// "de ligar pro João", "da reunião".
fn about(text: &str) -> String {
    let lower = text.to_lowercase();
    if ["da ", "do ", "das ", "dos "].iter().any(|p| lower.starts_with(p)) {
        text.to_string()
    } else {
        format!("de {text}")
    }
}

/// The answer to a new reminder.
pub fn confirm(reminder: &Reminder, now: i64, offset: i64) -> String {
    let when = when(reminder, now, offset);
    match reminder.kind {
        Kind::Say => format!("Combinado: {when} te lembro {}.", about(&reminder.text)),
        Kind::Ask => format!("Combinado: {when} eu faço isto: {}.", reminder.text),
    }
}

/// What Aureola says when it fires.
pub fn said(reminder: &Reminder) -> String {
    let mut chars = reminder.text.chars();
    let text: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    let text = text.trim_end_matches(['.', '!']);
    format!("⏰ {text}.")
}

// ---- sentences ----

/// A word of the sentence: as written (for the reminder's text) and normalized (to match).
struct Word {
    shown: String,
    plain: String,
}

fn words_of(text: &str) -> Vec<Word> {
    // "18:30" -> "18h30", so the time stays one word.
    let chars: Vec<char> = text.chars().collect();
    let mut fixed = String::with_capacity(text.len());
    for (i, c) in chars.iter().enumerate() {
        let digits_around =
            i > 0 && chars[i - 1].is_ascii_digit() && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        // "lembra-me", "meio-dia": two words.
        fixed.push(if *c == ':' && digits_around {
            'h'
        } else if *c == '-' {
            ' '
        } else {
            *c
        });
    }
    fixed
        .split_whitespace()
        .filter_map(|w| {
            let plain = normalize(w).replace(' ', "");
            let shown = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '%').to_string();
            (!plain.is_empty()).then_some(Word { shown, plain })
        })
        .collect()
}

fn number(word: &str) -> Option<u32> {
    if let Ok(n) = word.parse() {
        return Some(n);
    }
    Some(match word {
        "um" | "uma" => 1,
        "dois" | "duas" => 2,
        "tres" => 3,
        "quatro" => 4,
        "cinco" => 5,
        "seis" => 6,
        "sete" => 7,
        "oito" => 8,
        "nove" => 9,
        "dez" => 10,
        "onze" => 11,
        "doze" => 12,
        "quinze" => 15,
        "vinte" => 20,
        "trinta" => 30,
        "quarenta" => 40,
        "cinquenta" => 50,
        _ => return None,
    })
}

fn weekday_named(word: &str) -> Option<u8> {
    let word = word.strip_suffix('s').unwrap_or(word);
    Some(match word {
        "segunda" => 0,
        "terca" => 1,
        "quarta" => 2,
        "quinta" => 3,
        "sexta" => 4,
        "sabado" => 5,
        "domingo" => 6,
        _ => return None,
    })
}

#[derive(Default)]
struct Found {
    trigger: bool,
    repeat: Option<Repeat>,
    tomorrow: bool,
    today: bool,
    /// hour, minute, and whether "da tarde/noite/manhã" was said.
    time: Option<(u32, u32, bool)>,
    /// Seconds from now.
    relative: Option<i64>,
}

/// What a sentence asks about reminders, if it is one Aureola understands on its own.
pub fn parse(text: &str, now: i64, offset: i64) -> Option<Order> {
    let said = normalize(text);
    if matches!(
        said.as_str(),
        "quais sao meus lembretes"
            | "quais os meus lembretes"
            | "quais sao os meus lembretes"
            | "meus lembretes"
            | "lista os lembretes"
            | "lista meus lembretes"
            | "lista os meus lembretes"
            | "tenho algum lembrete"
            | "tenho lembretes"
            | "mostra os lembretes"
            | "mostra meus lembretes"
    ) {
        return Some(Order::List);
    }
    let plain: Vec<&str> = said.split_whitespace().collect();
    if let [verb, rest @ ..] = plain.as_slice()
        && matches!(*verb, "cancela" | "cancelar" | "apaga" | "apagar" | "tira" | "remove" | "exclui")
    {
        let rest = match rest {
            ["o", "lembrete", rest @ ..] | ["lembrete", rest @ ..] => rest,
            _ => return None,
        };
        let rest = match rest {
            ["de" | "do" | "da" | "dos" | "das" | "pra" | "para", rest @ ..] => rest,
            rest => rest,
        };
        return (!rest.is_empty()).then(|| Order::Cancel(rest.join(" ")));
    }
    add(text, now, offset).map(Order::Add)
}

fn add(text: &str, now: i64, offset: i64) -> Option<Draft> {
    let words = words_of(text);
    let plain: Vec<&str> = words.iter().map(|w| w.plain.as_str()).collect();
    let mut keep = vec![true; words.len()];
    let mut found = Found::default();
    let mut i = 0;
    while i < plain.len() {
        let rest = &plain[i..];
        let used = match rest {
            ["aureola", ..] if i == 0 => 1,
            ["por", "favor", ..] => 2,
            ["me", "lembra" | "lembre" | "lembrar" | "avisa" | "avise", ..] => {
                found.trigger = true;
                2
            }
            ["lembra" | "lembre", "me", ..] => {
                found.trigger = true;
                2
            }
            ["todo", "dia", ..] | ["todos", "os", "dias", ..] => {
                found.repeat = Some(Repeat::Daily);
                if rest.len() > 2 && rest[..3] == ["todos", "os", "dias"] { 3 } else { 2 }
            }
            ["de", "segunda", "a", "sexta", ..] => {
                found.repeat = Some(Repeat::Weekdays);
                if rest.get(4) == Some(&"feira") { 5 } else { 4 }
            }
            ["nos", "dias", "uteis", ..] => {
                found.repeat = Some(Repeat::Weekdays);
                3
            }
            ["dias", "uteis", ..] | ["dia", "util", ..] => {
                found.repeat = Some(Repeat::Weekdays);
                2
            }
            ["toda" | "todo", day, ..] | ["todas" | "todos", "as" | "os", day, ..] if weekday_named(day).is_some() => {
                let skip = if rest[0].ends_with('s') { 3 } else { 2 };
                found.repeat = weekday_named(day).map(Repeat::Weekly);
                if matches!(rest.get(skip), Some(&("feira" | "feiras"))) { skip + 1 } else { skip }
            }
            ["amanha", ..] => {
                found.tomorrow = true;
                1
            }
            ["hoje", ..] => {
                found.today = true;
                1
            }
            ["daqui", "a", n, unit, ..] | ["daqui", n, unit, ..] | ["em", n, unit, ..]
                if relative(n, unit).is_some() =>
            {
                found.relative = relative(n, unit);
                if rest[1] == "a" { 4 } else { 3 }
            }
            ["daqui", "a", "meia", "hora", ..] | ["em", "meia", "hora", ..] => {
                found.relative = Some(30 * 60);
                if rest[1] == "a" { 4 } else { 3 }
            }
            ["ao", "meio", "dia", ..] | ["meio", "dia", ..] => {
                found.time = Some((12, 0, true));
                if rest[0] == "ao" { 3 } else { 2 }
            }
            ["a", "meia", "noite", ..] | ["meia", "noite", ..] => {
                found.time = Some((0, 0, true));
                if rest[0] == "a" { 3 } else { 2 }
            }
            _ => match time_at(rest) {
                Some((time, used)) => {
                    found.time = Some(time);
                    used
                }
                None => 0,
            },
        };
        if used == 0 {
            i += 1;
        } else {
            keep[i..i + used].iter_mut().for_each(|k| *k = false);
            i += used;
        }
    }

    // What is left is the reminder (or the order, for a task).
    let mut left: Vec<&Word> = words.iter().zip(&keep).filter(|(_, k)| **k).map(|(w, _)| w).collect();
    while let Some(last) = left.last() {
        if matches!(last.plain.as_str(), "por" | "favor" | "pra" | "mim" | "ai" | "e") {
            left.pop();
        } else {
            break;
        }
    }
    if found.trigger
        && let Some(first) = left.first()
        && matches!(first.plain.as_str(), "de" | "que" | "pra" | "para")
    {
        left.remove(0);
    }
    let text = left.iter().map(|w| w.shown.as_str()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    let kind = if found.trigger { Kind::Say } else { Kind::Ask };
    // A task without "me lembra" must say it repeats: "todo dia às 8h me dá um resumo".
    if kind == Kind::Ask && found.repeat.is_none() {
        return None;
    }

    if let Some(secs) = found.relative {
        if found.repeat.is_some() || found.time.is_some() || found.tomorrow {
            return None;
        }
        let next = now + secs;
        let local = (next + offset).rem_euclid(DAY);
        let (hour, minute) = (u32::try_from(local / 3600).ok()?, u32::try_from(local % 3600 / 60).ok()?);
        return Some(Draft { text, kind, repeat: Repeat::Once, hour, minute, next });
    }
    let (mut hour, minute, period) = found.time?;
    if hour > 23 || minute > 59 {
        return None;
    }
    let repeat = found.repeat.unwrap_or(Repeat::Once);
    let today = local_day(now, offset);
    let next = if repeat != Repeat::Once {
        if found.tomorrow || found.today {
            return None;
        }
        next_time(repeat, hour, minute, now, offset)
    } else if found.tomorrow {
        at(today + 1, hour, minute, offset)
    } else {
        // "às 6" at two in the afternoon means six in the evening.
        if !period && (1..12).contains(&hour) && at(today, hour, minute, offset) <= now {
            let evening = at(today, hour + 12, minute, offset);
            if evening > now {
                hour += 12;
            }
        }
        next_time(Repeat::Once, hour, minute, now, offset)
    };
    Some(Draft { text, kind, repeat, hour, minute, next })
}

fn relative(n: &str, unit: &str) -> Option<i64> {
    let n = i64::from(number(n)?);
    let secs = match unit {
        "minuto" | "minutos" | "min" => 60,
        "hora" | "horas" => 3600,
        _ => return None,
    };
    (n > 0 && n * secs <= 7 * DAY).then_some(n * secs)
}

/// A time of day at the start of `rest`: "as 18h", "as 18h30", "as 18 30", "18 horas", "as 7 da noite".
/// Returns the time and how many words it took.
fn time_at(rest: &[&str]) -> Option<((u32, u32, bool), usize)> {
    let (start, explicit) = match rest {
        ["as" | "a" | "para" | "pras" | "pra", ..] => (1, true),
        _ => (0, false),
    };
    let first = rest.get(start)?;
    let (mut hour, mut minute, mut used, mut hourish) = if let Some((h, m)) = first.split_once('h') {
        let hour: u32 = h.parse().ok()?;
        let minute: u32 = if m.is_empty() { 0 } else { m.parse().ok()? };
        (hour, minute, start + 1, true)
    } else {
        (number(first)?, 0, start + 1, false)
    };
    if !hourish
        && let Some(m) = rest.get(used)
        && m.len() == 2
        && let Ok(m) = m.parse::<u32>()
    {
        minute = m;
        used += 1;
        hourish = true;
    }
    if matches!(rest.get(used), Some(&("hora" | "horas" | "h"))) {
        used += 1;
        hourish = true;
    }
    let mut period = false;
    if let Some(&"da" | &"de") = rest.get(used)
        && let Some(part) = rest.get(used + 1)
        && matches!(*part, "manha" | "tarde" | "noite" | "madrugada")
    {
        if matches!(*part, "tarde" | "noite") && hour < 12 {
            hour += 12;
        }
        period = true;
        used += 2;
        hourish = true;
    }
    // A bare number ("me lembra de 3 coisas") is not a time.
    if !(hourish || explicit) {
        return None;
    }
    Some(((hour, minute, period), used))
}

// ---- the list ----

pub struct Reminders {
    path: PathBuf,
    /// `Lembretes.md` in the vault.
    note: Option<PathBuf>,
    waker: Option<Arc<dyn Waker>>,
    offset: Offset,
    list: Mutex<Vec<Reminder>>,
}

impl Reminders {
    pub fn open(path: PathBuf, note: Option<PathBuf>, waker: Option<Arc<dyn Waker>>, offset: Offset) -> Self {
        let list: Vec<Reminder> =
            fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path, note, waker, offset, list: Mutex::new(list) }
    }

    pub fn offset(&self) -> i64 {
        (self.offset)()
    }

    pub fn list(&self) -> Vec<Reminder> {
        let mut list = self.list.lock().expect("reminders lock").clone();
        list.sort_by_key(|r| r.next);
        list
    }

    pub fn add(&self, draft: Draft) -> Reminder {
        let reminder = Reminder {
            id: crate::support::new_id("lem"),
            text: draft.text,
            kind: draft.kind,
            repeat: draft.repeat,
            hour: draft.hour,
            minute: draft.minute,
            next: draft.next,
        };
        let mut list = self.list.lock().expect("reminders lock");
        list.push(reminder.clone());
        self.saved(&list);
        if let Some(waker) = &self.waker {
            waker.set(&reminder.id, &local_iso(reminder.next, self.offset()));
        }
        reminder
    }

    pub fn cancel(&self, id: &str) -> Option<Reminder> {
        let mut list = self.list.lock().expect("reminders lock");
        let index = list.iter().position(|r| r.id == id)?;
        let gone = list.remove(index);
        self.saved(&list);
        if let Some(waker) = &self.waker {
            waker.clear(id);
        }
        Some(gone)
    }

    /// The reminders whose text has every one of these words.
    pub fn matching(&self, words: &str) -> Vec<Reminder> {
        let wanted: Vec<String> = normalize(words).split_whitespace().map(String::from).collect();
        self.list()
            .into_iter()
            .filter(|r| {
                let text = normalize(&r.text);
                let have: Vec<&str> = text.split_whitespace().collect();
                wanted.iter().all(|w| have.contains(&w.as_str()))
            })
            .collect()
    }

    /// The reminders due at `now`: `(on time, missed)`. Once reminders leave the list; repeats move
    /// to their next time.
    pub fn take_due(&self, now: i64) -> (Vec<Reminder>, Vec<Reminder>) {
        let offset = self.offset();
        let mut list = self.list.lock().expect("reminders lock");
        let (mut on_time, mut missed) = (Vec::new(), Vec::new());
        let mut changed = false;
        for reminder in list.iter_mut().filter(|r| r.next <= now) {
            changed = true;
            let fired = reminder.clone();
            if now - fired.next > LATE_SECS {
                missed.push(fired)
            } else {
                on_time.push(fired)
            }
            if reminder.repeat != Repeat::Once {
                reminder.next = next_time(reminder.repeat, reminder.hour, reminder.minute, now, offset);
                if let Some(waker) = &self.waker {
                    waker.set(&reminder.id, &local_iso(reminder.next, offset));
                }
            }
        }
        if changed {
            list.retain(|r| r.repeat != Repeat::Once || r.next > now);
            for gone in on_time.iter().chain(&missed).filter(|r| r.repeat == Repeat::Once) {
                if let Some(waker) = &self.waker {
                    waker.clear(&gone.id);
                }
            }
            self.saved(&list);
        }
        (on_time, missed)
    }

    /// Sets every wake-up again and removes those of reminders that are gone (on start).
    pub fn resync(&self) {
        let Some(waker) = &self.waker else { return };
        let offset = self.offset();
        let list = self.list.lock().expect("reminders lock");
        let ids: Vec<String> = list.iter().map(|r| r.id.clone()).collect();
        waker.keep_only(&ids);
        for reminder in list.iter() {
            waker.set(&reminder.id, &local_iso(reminder.next, offset));
        }
        self.write_note(&list);
    }

    /// Spoken list.
    pub fn describe_all(&self, now: i64) -> String {
        let list = self.list();
        if list.is_empty() {
            return "Você não tem nenhum lembrete.".into();
        }
        let offset = self.offset();
        let lines: Vec<String> = list
            .iter()
            .map(|r| match r.kind {
                Kind::Say => format!("- {}: {}", when(r, now, offset), r.text),
                Kind::Ask => format!("- {}: eu faço \"{}\"", when(r, now, offset), r.text),
            })
            .collect();
        let head = if list.len() == 1 {
            "Você tem um lembrete:".to_string()
        } else {
            format!("Você tem {} lembretes:", list.len())
        };
        format!("{head}\n{}", lines.join("\n"))
    }

    fn saved(&self, list: &[Reminder]) {
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        match serde_json::to_vec_pretty(list) {
            Ok(bytes) => {
                if let Err(e) = aureola_core::fs::atomic_write(&self.path, &bytes) {
                    tracing::warn!(error = %e, "could not save the reminders");
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not save the reminders"),
        }
        self.write_note(list);
    }

    fn write_note(&self, list: &[Reminder]) {
        let Some(note) = &self.note else { return };
        let offset = self.offset();
        let mut sorted = list.to_vec();
        sorted.sort_by_key(|r| r.next);
        let mut text = String::from(
            "---\ntags: [aureola/lembretes]\ndescricao: \"Os lembretes da Auréola. Ela reescreve esta nota; para mudar, peça a \
             ela.\"\n---\n# Lembretes\n\n",
        );
        if sorted.is_empty() {
            text.push_str("Nenhum lembrete agora.\n");
        }
        for r in &sorted {
            let iso = local_iso(r.next, offset);
            let next = format!("{}/{} {}", &iso[8..10], &iso[5..7], &iso[11..16]);
            let every = match r.repeat {
                Repeat::Once => String::new(),
                _ => format!(" ({})", when(r, 0, offset).split(" às ").next().unwrap_or_default()),
            };
            let task = if r.kind == Kind::Ask { " *(tarefa: a Auréola faz)*" } else { "" };
            text.push_str(&format!("- {next}{every}: {}{task}\n", r.text));
        }
        if let Err(e) = fs::write(note, text) {
            tracing::warn!(error = %e, "could not write Lembretes.md");
        }
    }
}

// ---- the model's tool ----

/// `reminders`: add, list and cancel reminders.
pub struct RemindersTool(pub Arc<Reminders>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolArgs {
    action: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    repeat: Option<String>,
    #[serde(default)]
    weekday: Option<u8>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    id: Option<String>,
}

fn now_secs() -> i64 {
    aureola_core::time::unix_secs(std::time::SystemTime::now())
}

fn shown(r: &Reminder, now: i64, offset: i64) -> Value {
    json!({"id": r.id, "text": r.text, "kind": r.kind, "when": when(r, now, offset), "next_local": local_iso(r.next, offset)})
}

impl Tool for RemindersTool {
    fn name(&self) -> &'static str {
        "reminders"
    }

    fn description(&self) -> &'static str {
        "The user's reminders and scheduled tasks. add: text, at (\"YYYY-MM-DD HH:MM\", the user's local time; for a \
         repeat only the time counts), repeat (once, daily, weekdays, weekly with weekday 0=Monday..6=Sunday), kind \
         (say: at that time Aureola says the text, \"me lembra de…\"; ask: at that time the text is sent to you as a \
         message, for tasks like \"todo dia às 8h me dá um resumo do dia\"). list. cancel (id, from list). Aureola fires \
         them itself, even if it was closed (Windows opens it). Outputs give now_local."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["add", "list", "cancel"]},
                "text": {"type": "string"},
                "at": {"type": "string", "description": "YYYY-MM-DD HH:MM, local time"},
                "repeat": {"type": "string", "enum": ["once", "daily", "weekdays", "weekly"]},
                "weekday": {"type": "integer", "minimum": 0, "maximum": 6},
                "kind": {"type": "string", "enum": ["say", "ask"]},
                "id": {"type": "string"}
            },
            "required": ["action"]
        })
    }

    fn tier(&self, args: &Value) -> Tier {
        if args["action"].as_str() == Some("list") { Tier::Read } else { Tier::Write }
    }

    fn describe(&self, args: &Value) -> String {
        match args["action"].as_str().unwrap_or("?") {
            "add" => format!("set a reminder: {}", args["text"].as_str().unwrap_or("?")),
            "cancel" => "cancel a reminder".into(),
            _ => "list the reminders".into(),
        }
    }

    fn run(&self, args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async move {
            let args: ToolArgs = parse_args(args)?;
            let reminders = &self.0;
            let (now, offset) = (now_secs(), reminders.offset());
            let now_local = local_iso(now, offset);
            match args.action.as_str() {
                "list" => {
                    let list: Vec<Value> = reminders.list().iter().map(|r| shown(r, now, offset)).collect();
                    Ok(json!({"now_local": now_local, "reminders": list}))
                }
                "cancel" => {
                    let id = args.id.ok_or_else(|| ToolError("cancel needs the id (from list)".into()))?;
                    let gone = reminders.cancel(&id).ok_or_else(|| ToolError(format!("no reminder {id:?}")))?;
                    Ok(json!({"cancelled": gone.text}))
                }
                "add" => {
                    let text =
                        args.text.filter(|t| !t.trim().is_empty()).ok_or_else(|| ToolError("text is empty".into()))?;
                    let at = args.at.ok_or_else(|| ToolError("add needs at (YYYY-MM-DD HH:MM)".into()))?;
                    let (day, hour, minute) = parse_local(&at)
                        .ok_or_else(|| ToolError(format!("at must be YYYY-MM-DD HH:MM, not {at:?}")))?;
                    let repeat = match (args.repeat.as_deref().unwrap_or("once"), args.weekday) {
                        ("once", _) => Repeat::Once,
                        ("daily", _) => Repeat::Daily,
                        ("weekdays", _) => Repeat::Weekdays,
                        ("weekly", Some(day)) if day < 7 => Repeat::Weekly(day),
                        ("weekly", _) => return Err(ToolError("weekly needs weekday 0-6 (0 = Monday)".into())),
                        (other, _) => return Err(ToolError(format!("unknown repeat {other:?}"))),
                    };
                    let kind = if args.kind.as_deref() == Some("ask") { Kind::Ask } else { Kind::Say };
                    let next = if repeat == Repeat::Once {
                        let t = at_parts(day, hour, minute, offset);
                        if t <= now {
                            return Err(ToolError(format!("{at} has passed (now is {now_local})")));
                        }
                        t
                    } else {
                        next_time(repeat, hour, minute, now, offset)
                    };
                    let reminder =
                        reminders.add(Draft { text: text.trim().to_string(), kind, repeat, hour, minute, next });
                    Ok(json!({"added": shown(&reminder, now, offset), "now_local": now_local,
                              "say": confirm(&reminder, now, offset)}))
                }
                other => Err(ToolError(format!("unknown action {other:?}"))),
            }
        })
    }
}

fn at_parts(day: i64, hour: u32, minute: u32, offset: i64) -> i64 {
    at(day, hour, minute, offset)
}

/// "YYYY-MM-DD HH:MM" (or with a T) -> (local day, hour, minute).
fn parse_local(text: &str) -> Option<(i64, u32, u32)> {
    let text = text.trim().replace('T', " ");
    let (date, time) = text.split_once(' ')?;
    let mut date = date.split('-');
    let (y, m, d) = (date.next()?.parse().ok()?, date.next()?.parse().ok()?, date.next()?.parse().ok()?);
    let mut time = time.split(':');
    let (hour, minute): (u32, u32) = (time.next()?.parse().ok()?, time.next()?.parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hour > 23 || minute > 59 {
        return None;
    }
    Some((days_from_civil(y, m, d), hour, minute))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Brasília (UTC-3).
    const OFFSET: i64 = -3 * 3600;

    /// A local time on 2026-12-11 (a Friday) as unix seconds.
    fn friday(hour: u32, minute: u32) -> i64 {
        at(days_from_civil(2026, 12, 11), hour, minute, OFFSET)
    }

    fn draft(text: &str, now: i64) -> Draft {
        match parse(text, now, OFFSET) {
            Some(Order::Add(draft)) => draft,
            other => panic!("{text:?}: {other:?}"),
        }
    }

    fn local(t: i64) -> String {
        local_iso(t, OFFSET)
    }

    #[test]
    fn times_of_day() {
        let now = friday(14, 0);
        let d = draft("Aureola, me lembra às 18h de ligar pro João", now);
        assert_eq!((d.text.as_str(), d.kind, d.repeat), ("ligar pro João", Kind::Say, Repeat::Once));
        assert_eq!(local(d.next), "2026-12-11T18:00:00");
        assert_eq!(local(draft("me lembra de ligar pro João às 18:30", now).next), "2026-12-11T18:30:00");
        assert_eq!(local(draft("me lembra às 18h30 de X", now).next), "2026-12-11T18:30:00");
        assert_eq!(local(draft("me lembra às 7 da noite de X", now).next), "2026-12-11T19:00:00");
        assert_eq!(local(draft("me lembra ao meio-dia de X", now).next), "2026-12-12T12:00:00");
        // Said at 19h: tomorrow.
        assert_eq!(local(draft("me lembra às 18h de X", friday(19, 0)).next), "2026-12-12T18:00:00");
        // "às 6" in the afternoon: six in the evening.
        assert_eq!(local(draft("me lembra às 6 de X", now).next), "2026-12-11T18:00:00");
        assert_eq!(local(draft("me lembra às 6 da manhã de X", now).next), "2026-12-12T06:00:00");
        assert_eq!(local(draft("amanhã às 9h me lembra de pagar a conta", now).next), "2026-12-12T09:00:00");
        assert_eq!(draft("amanhã às 9h me lembra de pagar a conta", now).text, "pagar a conta");
    }

    #[test]
    fn from_now() {
        let now = friday(14, 0);
        let d = draft("me lembra daqui a 20 minutos de tirar o bolo", now);
        assert_eq!((d.next - now, d.text.as_str(), d.hour, d.minute), (1200, "tirar o bolo", 14, 20));
        assert_eq!(draft("me avisa em 2 horas pra sair", now).next - now, 7200);
        assert_eq!(draft("me lembra daqui a meia hora de X", now).next - now, 1800);
        assert_eq!(draft("me lembra daqui a uma hora de X", now).next - now, 3600);
    }

    #[test]
    fn repeats_and_tasks() {
        let now = friday(10, 0);
        let d = draft("todo dia às 8h me lembra de tomar o remédio", now);
        assert_eq!((d.repeat, d.kind, d.text.as_str()), (Repeat::Daily, Kind::Say, "tomar o remédio"));
        assert_eq!(local(d.next), "2026-12-12T08:00:00");
        let task = draft("todo dia às 8h me dá um resumo do dia", now);
        assert_eq!((task.kind, task.text.as_str()), (Kind::Ask, "me dá um resumo do dia"));
        // Friday 10h: the next weekday at 9h is Monday.
        let weekdays = draft("de segunda a sexta às 9h me lembra do ponto", now);
        assert_eq!((weekdays.repeat, local(weekdays.next)), (Repeat::Weekdays, "2026-12-14T09:00:00".into()));
        assert_eq!(weekdays.text, "do ponto");
        let monday = draft("toda segunda às 9h me lembra da reunião", now);
        assert_eq!((monday.repeat, local(monday.next)), (Repeat::Weekly(0), "2026-12-14T09:00:00".into()));
        // On a Friday at 10h, "toda sexta às 9h" is next Friday.
        assert_eq!(local(draft("toda sexta às 9h me lembra de X", now).next), "2026-12-18T09:00:00");
    }

    #[test]
    fn what_is_not_a_reminder() {
        let now = friday(14, 0);
        for text in [
            "às 18h tenho reunião",
            "me lembra de ligar pro João",
            "me lembra às 25h de X",
            "me lembra às 18h",
            "o que é um lembrete",
            "me lembra de 3 coisas",
        ] {
            assert!(!matches!(parse(text, now, OFFSET), Some(Order::Add(_))), "{text:?}");
        }
        assert_eq!(parse("Quais são meus lembretes?", now, OFFSET), Some(Order::List));
        assert_eq!(parse("cancela o lembrete do João", now, OFFSET), Some(Order::Cancel("joao".into())));
        assert_eq!(parse("cancela o pedido", now, OFFSET), None);
    }

    #[derive(Default)]
    struct Log(Mutex<Vec<String>>);

    impl Waker for Log {
        fn set(&self, id: &str, local: &str) {
            self.0.lock().unwrap().push(format!("set {id} {local}"));
        }
        fn clear(&self, id: &str) {
            self.0.lock().unwrap().push(format!("clear {id}"));
        }
        fn keep_only(&self, ids: &[String]) {
            self.0.lock().unwrap().push(format!("keep {}", ids.len()));
        }
    }

    #[test]
    fn firing_removes_once_and_moves_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let log = Arc::new(Log::default());
        let note = dir.path().join("Lembretes.md");
        let reminders = Reminders::open(
            dir.path().join("reminders.json"),
            Some(note.clone()),
            Some(log.clone()),
            Arc::new(|| OFFSET),
        );
        let now = friday(14, 0);
        let once = reminders.add(draft("me lembra às 18h de ligar pro João", now));
        let daily = reminders.add(draft("todo dia às 8h me lembra de tomar o remédio", now));
        assert!(fs::read_to_string(&note).unwrap().contains("- 11/12 18:00: ligar pro João"));
        assert_eq!(reminders.take_due(friday(17, 59)), (vec![], vec![]));

        let (on_time, missed) = reminders.take_due(friday(18, 0) + 5);
        assert_eq!((on_time.len(), missed.len()), (1, 0));
        assert_eq!(on_time[0].text, "ligar pro João");
        assert_eq!(reminders.list().len(), 1, "the once reminder is gone");

        // Aureola was closed for two days: the daily one is said once, as missed, then moves on.
        let later = friday(8, 0) + 2 * DAY + 3600;
        let (on_time, missed) = reminders.take_due(later);
        assert_eq!((on_time.len(), missed.len()), (0, 1));
        assert_eq!(local(reminders.list()[0].next), "2026-12-14T08:00:00");

        let calls = log.0.lock().unwrap().clone();
        assert!(calls.contains(&format!("set {} 2026-12-11T18:00:00", once.id)));
        assert!(calls.contains(&format!("clear {}", once.id)));
        assert!(calls.contains(&format!("set {} 2026-12-14T08:00:00", daily.id)));

        // Kept on disk.
        let again = Reminders::open(dir.path().join("reminders.json"), None, None, Arc::new(|| OFFSET));
        assert_eq!(again.list(), reminders.list());
        assert_eq!(again.matching("remédio").len(), 1);
        assert!(again.cancel(&daily.id).is_some());
        assert!(again.list().is_empty());
    }

    #[test]
    fn answers() {
        let now = friday(14, 0);
        let r = |d: Draft| Reminder {
            id: "x".into(),
            text: d.text,
            kind: d.kind,
            repeat: d.repeat,
            hour: d.hour,
            minute: d.minute,
            next: d.next,
        };
        let call = r(draft("me lembra às 18h de ligar pro João", now));
        assert_eq!(confirm(&call, now, OFFSET), "Combinado: hoje às 18:00 te lembro de ligar pro João.");
        assert_eq!(said(&call), "⏰ Ligar pro João.");
        let meeting = r(draft("toda segunda às 9h me lembra da reunião", now));
        assert_eq!(confirm(&meeting, now, OFFSET), "Combinado: toda segunda às 09:00 te lembro da reunião.");
        let task = r(draft("todo dia às 8h me dá um resumo do dia", now));
        assert_eq!(confirm(&task, now, OFFSET), "Combinado: todo dia às 08:00 eu faço isto: me dá um resumo do dia.");
        assert_eq!(parse_local("2026-12-24 20:30"), Some((days_from_civil(2026, 12, 24), 20, 30)));
        assert_eq!(parse_local("amanhã"), None);
    }
}
