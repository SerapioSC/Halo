//! "Bom dia": once a day, the first time the user is at the PC from [`FROM_HOUR`] on, Aureola says the
//! date, the weather in the user's city, today's reminders and what it is watching. Built on the PC:
//! no model request. The weather comes from Open-Meteo (no key); the city is looked up once.
//!
//! `morning.json` (data folder) keeps it on or off, the city, where it is, and the last day it was said.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::instant::normalize;

/// The conversation's label (a notice: said out loud, the window flashes, phones are told).
pub const CLIENT: &str = "Bom dia";
pub const GEO_URL: &str = "https://geocoding-api.open-meteo.com";
pub const WEATHER_URL: &str = "https://api.open-meteo.com";
/// Not said before this local hour.
pub const FROM_HOUR: i64 = 5;
/// The user is at the PC: input this recently (seconds).
pub const PRESENT_SECS: u64 = 120;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    pub admin: String,
    pub country: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct State {
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    city: Option<String>,
    #[serde(default)]
    place: Option<Place>,
    /// The local day number it was last said.
    #[serde(default)]
    last_day: Option<i64>,
}

fn yes() -> bool {
    true
}

impl Default for State {
    fn default() -> Self {
        Self { enabled: true, city: None, place: None, last_day: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Weather {
    pub now: f64,
    pub now_code: u32,
    pub min: f64,
    pub max: f64,
    /// Chance of rain today, percent.
    pub rain: u32,
    pub code: u32,
}

/// What the user can say about it, understood on the PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    On,
    Off,
    City(String),
}

pub struct Morning {
    path: PathBuf,
    state: Mutex<State>,
    http: reqwest::Client,
    geo_url: String,
    weather_url: String,
}

impl Morning {
    pub fn open(path: PathBuf) -> Self {
        Self::with_urls(path, GEO_URL, WEATHER_URL)
    }

    pub fn with_urls(path: PathBuf, geo_url: &str, weather_url: &str) -> Self {
        let state = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default();
        Self {
            path,
            state: Mutex::new(state),
            http,
            geo_url: geo_url.trim_end_matches('/').to_string(),
            weather_url: weather_url.trim_end_matches('/').to_string(),
        }
    }

    fn save(&self, state: &State) {
        if let Ok(text) = serde_json::to_string_pretty(state)
            && let Err(e) = aureola_core::fs::atomic_write(&self.path, text.as_bytes())
        {
            tracing::warn!("could not save {}: {e}", self.path.display());
        }
    }

    /// Whether it is time: on, from [`FROM_HOUR`], not yet today, and the user is at the PC
    /// (`idle`: seconds since the last input; `None`: unknown, taken as away).
    pub fn due(&self, now: i64, offset: i64, idle: Option<u64>) -> bool {
        let state = self.state.lock().expect("morning lock");
        let local = now + offset;
        state.enabled
            && local.rem_euclid(86_400) / 3600 >= FROM_HOUR
            && state.last_day != Some(local.div_euclid(86_400))
            && idle.is_some_and(|secs| secs <= PRESENT_SECS)
    }

    /// Said today: not again until tomorrow.
    pub fn mark(&self, now: i64, offset: i64) {
        let mut state = self.state.lock().expect("morning lock");
        state.last_day = Some((now + offset).div_euclid(86_400));
        self.save(&state);
    }

    pub fn city(&self) -> Option<String> {
        self.state.lock().expect("morning lock").city.clone()
    }

    pub fn place(&self) -> Option<Place> {
        self.state.lock().expect("morning lock").place.clone()
    }

    /// Does what the user said; the answer.
    pub fn apply(&self, order: &Order) -> String {
        let mut state = self.state.lock().expect("morning lock");
        let answer = match order {
            Order::On => {
                state.enabled = true;
                "Pronto: todo dia, na primeira vez que você usar o PC, eu te dou bom dia com o clima e os lembretes."
                    .to_string()
            }
            Order::Off => {
                state.enabled = false;
                "Pronto, desliguei o bom dia. Para voltar, é só dizer \"liga o bom dia\".".to_string()
            }
            Order::City(city) => {
                state.city = Some(city.clone());
                state.place = None;
                format!("Anotado: sua cidade é {city}. Vou usar ela para o clima do bom dia.")
            }
        };
        self.save(&state);
        answer
    }

    /// Today's weather in the user's city (the city is looked up the first time); `None` without a
    /// city or when Open-Meteo does not answer.
    pub async fn weather(&self) -> Option<(Place, Weather)> {
        let place = match self.place() {
            Some(place) => place,
            None => {
                let city = self.city()?;
                let place = self.look_up(&city).await?;
                let mut state = self.state.lock().expect("morning lock");
                state.place = Some(place.clone());
                self.save(&state);
                place
            }
        };
        let url = format!("{}/v1/forecast", self.weather_url);
        let query = [
            ("latitude", place.lat.to_string()),
            ("longitude", place.lon.to_string()),
            ("current", "temperature_2m,weather_code".to_string()),
            ("daily", "temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code".to_string()),
            ("timezone", "auto".to_string()),
            ("forecast_days", "1".to_string()),
        ];
        let body = self.get_json(&url, &query).await?;
        Some((place, weather_of(&body)?))
    }

    async fn get_json<K: AsRef<str>, V: AsRef<str>>(&self, url: &str, query: &[(K, V)]) -> Option<Value> {
        let query: Vec<String> =
            query.iter().map(|(k, v)| format!("{}={}", encode(k.as_ref()), encode(v.as_ref()))).collect();
        let text = self.http.get(format!("{url}?{}", query.join("&"))).send().await.ok()?.text().await.ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Finds the city. Said out loud there are no commas ("capivari de baixo santa catarina"): the
    /// words are tried from all to fewer, and those left out must match the state or the country.
    async fn look_up(&self, city: &str) -> Option<Place> {
        let parts: Vec<&str> = city.split([',', '-']).map(str::trim).filter(|p| !p.is_empty()).collect();
        let first = parts.first()?;
        let words: Vec<&str> = first.split_whitespace().collect();
        for take in (1..=words.len()).rev() {
            let name = words[..take].join(" ");
            let mut hints: Vec<String> = vec![words[take..].join(" ")];
            hints.extend(parts[1..].iter().map(|p| p.to_string()));
            let hints: Vec<String> = hints.iter().map(|h| normalize(h)).filter(|h| !h.is_empty()).collect();
            let url = format!("{}/v1/search", self.geo_url);
            let query = [("name", name.as_str()), ("count", "10"), ("language", "pt"), ("format", "json")];
            let body = self.get_json(&url, &query).await?;
            if let Some(place) = pick(&body, &hints) {
                return Some(place);
            }
        }
        None
    }
}

/// Percent-encodes a query value.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b',' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The result whose state or country matches every hint (the first one when there are none).
fn pick(body: &Value, hints: &[String]) -> Option<Place> {
    let results = body["results"].as_array()?;
    results
        .iter()
        .find(|r| {
            let place = normalize(&format!(
                "{} {} {}",
                r["admin1"].as_str().unwrap_or(""),
                r["country"].as_str().unwrap_or(""),
                r["country_code"].as_str().unwrap_or("")
            ));
            hints.iter().all(|hint| {
                let hint = hint.replace("brazil", "brasil");
                place.replace("brazil", "brasil").contains(&hint)
            })
        })
        .map(|r| Place {
            name: r["name"].as_str().unwrap_or("").to_string(),
            admin: r["admin1"].as_str().unwrap_or("").to_string(),
            country: r["country"].as_str().unwrap_or("").to_string(),
            lat: r["latitude"].as_f64().unwrap_or(0.0),
            lon: r["longitude"].as_f64().unwrap_or(0.0),
        })
}

fn weather_of(body: &Value) -> Option<Weather> {
    let day = |key: &str| body["daily"][key][0].as_f64();
    Some(Weather {
        now: body["current"]["temperature_2m"].as_f64()?,
        now_code: body["current"]["weather_code"].as_u64().unwrap_or(0) as u32,
        min: day("temperature_2m_min")?,
        max: day("temperature_2m_max")?,
        rain: day("precipitation_probability_max").unwrap_or(0.0).round() as u32,
        code: day("weather_code").unwrap_or(0.0) as u32,
    })
}

/// The WMO weather code in words.
pub fn sky(code: u32) -> &'static str {
    match code {
        0 => "céu limpo",
        1 => "céu quase limpo",
        2 => "parcialmente nublado",
        3 => "nublado",
        45 | 48 => "neblina",
        51..=57 => "garoa",
        61..=67 => "chuva",
        71..=77 => "neve",
        80..=82 => "pancadas de chuva",
        85 | 86 => "pancadas de neve",
        95..=99 => "trovoadas",
        _ => "tempo variável",
    }
}

/// "minha cidade é …", "liga/desliga o bom dia".
pub fn parse(text: &str) -> Option<Order> {
    let said = normalize(text);
    for off in ["desliga o bom dia", "desativa o bom dia", "nao quero mais o bom dia", "para com o bom dia"] {
        if said.starts_with(off) {
            return Some(Order::Off);
        }
    }
    for on in ["liga o bom dia", "ativa o bom dia", "volta o bom dia", "religa o bom dia"] {
        if said.starts_with(on) {
            return Some(Order::On);
        }
    }
    let lower = text.to_lowercase();
    for marker in ["minha cidade é ", "minha cidade e ", "eu moro em ", "moro em "] {
        if let Some(at) = lower.find(marker)
            && lower[..at].trim_matches(|c: char| !c.is_alphanumeric()).split_whitespace().count() <= 1
        {
            let city = text.get(at + marker.len()..)?.trim().trim_end_matches(['.', '!', '?']).trim();
            if !city.is_empty() && city.split_whitespace().count() <= 8 {
                return Some(Order::City(city.to_string()));
            }
        }
    }
    None
}

const WEEKDAYS: [&str; 7] =
    ["segunda-feira", "terça-feira", "quarta-feira", "quinta-feira", "sexta-feira", "sábado", "domingo"];
const MONTHS: [&str; 12] = [
    "janeiro",
    "fevereiro",
    "março",
    "abril",
    "maio",
    "junho",
    "julho",
    "agosto",
    "setembro",
    "outubro",
    "novembro",
    "dezembro",
];

/// "Bom dia", "Boa tarde" or "Boa noite" for the local hour.
pub fn greeting(now: i64, offset: i64) -> &'static str {
    match (now + offset).rem_euclid(86_400) / 3600 {
        5..=11 => "Bom dia",
        12..=17 => "Boa tarde",
        _ => "Boa noite",
    }
}

fn temp(value: f64) -> String {
    format!("{} °C", value.round() as i64)
}

/// The brief. `today`: (hour, minute, text) of today's reminders; `watching`: what Aureola watches.
pub fn brief(
    now: i64,
    offset: i64,
    weather: Option<&(Place, Weather)>,
    city: Option<&str>,
    today: &[(u8, u8, String)],
    watching: &[String],
) -> String {
    let local = now + offset;
    let days = local.div_euclid(86_400);
    let (_, month, day) = aureola_core::time::civil_from_days(days);
    let secs = local.rem_euclid(86_400);
    let mut text = format!(
        "{}! Hoje é {}, {} de {}. Agora são {:02}:{:02}.",
        greeting(now, offset),
        WEEKDAYS[(days + 3).rem_euclid(7) as usize],
        day,
        MONTHS[(month as usize).saturating_sub(1).min(11)],
        secs / 3600,
        secs / 60 % 60
    );
    match (weather, city) {
        (Some((place, w)), _) => {
            text.push_str(&format!(
                "\n\nEm {} agora faz {}, {}. Hoje: mínima de {} e máxima de {}, {}.",
                place.name,
                temp(w.now),
                sky(w.now_code),
                temp(w.min),
                temp(w.max),
                sky(w.code)
            ));
            if w.rain >= 50 {
                text.push_str(&format!(" {}% de chance de chuva: leva o guarda-chuva.", w.rain));
            } else if w.rain >= 20 {
                text.push_str(&format!(" {}% de chance de chuva.", w.rain));
            }
        }
        (None, Some(city)) => text.push_str(&format!("\n\nNão consegui ver o clima de {city} agora.")),
        (None, None) => text.push_str(
            "\n\nPara eu falar o clima, me diga sua cidade: \"minha cidade é …\" (com o estado, se tiver nome repetido).",
        ),
    }
    if today.is_empty() {
        text.push_str("\n\nVocê não tem lembretes para hoje.");
    } else {
        text.push_str("\n\nSeus lembretes de hoje:");
        for (hour, minute, what) in today {
            text.push_str(&format!("\n- {hour:02}:{minute:02}: {what}"));
        }
    }
    if !watching.is_empty() {
        text.push_str("\n\nEstou de olho em:");
        for what in watching {
            text.push_str(&format!("\n- {what}"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_user_says() {
        assert_eq!(parse("Aureola, desliga o bom dia"), Some(Order::Off));
        assert_eq!(parse("liga o bom dia"), Some(Order::On));
        assert_eq!(
            parse("Minha cidade é Capivari de Baixo, Santa Catarina."),
            Some(Order::City("Capivari de Baixo, Santa Catarina".into()))
        );
        assert_eq!(parse("bom dia"), None);
        assert_eq!(parse("qual a capital da minha cidade é bonita e grande e linda e tudo mais demais"), None);
    }

    #[test]
    fn the_brief_reads_well() {
        // Friday 2026-12-11 07:42 local (UTC-3).
        let offset = -3 * 3600;
        let now = aureola_core::time::days_from_civil(2026, 12, 11) * 86_400 + (7 * 3600 + 42 * 60) - offset;
        let place = Place {
            name: "Capivari de Baixo".into(),
            admin: "SC".into(),
            country: "Brasil".into(),
            lat: 0.0,
            lon: 0.0,
        };
        let weather = Weather { now: 23.6, now_code: 3, min: 19.2, max: 29.5, rain: 70, code: 61 };
        let text = brief(now, offset, Some(&(place, weather)), None, &[(18, 0, "ligar pro João".into())], &[]);
        assert!(text.starts_with("Bom dia! Hoje é sexta-feira, 11 de dezembro. Agora são 07:42."), "{text}");
        assert!(text.contains(
            "Em Capivari de Baixo agora faz 24 °C, nublado. Hoje: mínima de 19 °C e máxima de 30 °C, chuva."
        ));
        assert!(text.contains("70% de chance de chuva: leva o guarda-chuva."));
        assert!(text.contains("- 18:00: ligar pro João"));
        let bare = brief(now + 6 * 3600, offset, None, None, &[], &["o download em Downloads".into()]);
        assert!(
            bare.starts_with("Boa tarde!") && bare.contains("minha cidade é") && bare.contains("Estou de olho em:")
        );
    }

    #[test]
    fn once_a_day_from_five_when_the_user_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let morning = Morning::open(dir.path().join("morning.json"));
        let day = aureola_core::time::days_from_civil(2026, 12, 11) * 86_400;
        assert!(!morning.due(day + 4 * 3600, 0, Some(5)), "too early");
        assert!(!morning.due(day + 7 * 3600, 0, Some(3600)), "away");
        assert!(morning.due(day + 7 * 3600, 0, Some(5)));
        morning.mark(day + 7 * 3600, 0);
        assert!(!morning.due(day + 9 * 3600, 0, Some(5)), "once a day");
        assert!(morning.due(day + 86_400 + 6 * 3600, 0, Some(5)), "tomorrow again");
        morning.apply(&Order::Off);
        let again = Morning::open(dir.path().join("morning.json"));
        assert!(!again.due(day + 86_400 + 6 * 3600, 0, Some(5)), "off is kept");
    }

    /// Asks Open-Meteo for real (run by hand): AUREOLA_CITY="Cidade, Estado".
    #[tokio::test]
    #[ignore = "asks Open-Meteo for real: run by hand"]
    async fn real_weather() {
        let dir = tempfile::tempdir().unwrap();
        let morning = Morning::open(dir.path().join("morning.json"));
        morning.apply(&Order::City(std::env::var("AUREOLA_CITY").expect("AUREOLA_CITY")));
        let (place, weather) = morning.weather().await.expect("no weather");
        println!("{place:?}\n{weather:?}");
        println!(
            "{}",
            brief(crate::now_secs(), aureola_core::time::local_offset_secs(), Some(&(place, weather)), None, &[], &[])
        );
    }

    #[tokio::test]
    async fn the_city_is_found_and_the_weather_read() {
        use axum::routing::get;
        let app = axum::Router::new()
            .route(
                "/v1/search",
                get(|uri: axum::http::Uri| async move {
                    let results = if uri.query().unwrap_or("").contains("name=capivari%20de%20baixo&") {
                        serde_json::json!([
                            {"name": "Capivari de Baixo", "admin1": "Santa Catarina", "country": "Brasil", "latitude": -28.44, "longitude": -48.95}
                        ])
                    } else {
                        serde_json::json!([])
                    };
                    serde_json::json!({ "results": results }).to_string()
                }),
            )
            .route(
                "/v1/forecast",
                get(|| async {
                    serde_json::json!({
                        "current": {"temperature_2m": 24.1, "weather_code": 2},
                        "daily": {"temperature_2m_min": [18.0], "temperature_2m_max": [28.0],
                                  "precipitation_probability_max": [10], "weather_code": [1]}
                    })
                    .to_string()
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let dir = tempfile::tempdir().unwrap();
        let morning = Morning::with_urls(dir.path().join("morning.json"), &url, &url);
        assert!(morning.weather().await.is_none(), "no city yet");
        morning.apply(&Order::City("capivari de baixo santa catarina".into()));
        let (place, weather) = morning.weather().await.unwrap();
        assert_eq!((place.name.as_str(), place.admin.as_str()), ("Capivari de Baixo", "Santa Catarina"));
        assert_eq!((weather.min, weather.max, weather.rain), (18.0, 28.0, 10));
        assert!(morning.place().is_some(), "looked up once, kept");
    }
}
