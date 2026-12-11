//! Instant commands: short everyday orders ("volume 30", "pausa", "abre o Spotify") done at once
//! on the PC, without asking the model, so they cost no request and no wait.
//!
//! Only whole sentences match: anything more ("abre o Spotify e toca rock") goes to the model as
//! usual. Missing a command is fine; doing the wrong thing is not.

use serde_json::{Value, json};

/// The label a run done this way shows instead of a model name.
pub const MODEL: &str = "instantâneo";

/// One instant command: the tool call that does it and what to say when it is done.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub tool: &'static str,
    pub args: Value,
    /// The ready answer (for "what is playing", [`answer`] builds it from the tool's output).
    pub done: String,
    /// Opening an app by name: if it fails, the model gets the sentence instead.
    pub opens: bool,
}

impl Command {
    fn new(tool: &'static str, args: Value, done: impl Into<String>) -> Self {
        Self { tool, args, done: done.into(), opens: false }
    }
}

/// Sites "abre o …" opens in Aureola's own browser: (what is said, address, name in the answer).
const SITES: [(&str, &str, &str); 8] = [
    ("youtube", "https://www.youtube.com", "o YouTube"),
    ("google", "https://www.google.com", "o Google"),
    ("gmail", "https://mail.google.com", "o Gmail"),
    ("netflix", "https://www.netflix.com", "a Netflix"),
    ("instagram", "https://www.instagram.com", "o Instagram"),
    ("github", "https://github.com", "o GitHub"),
    ("chatgpt", "https://chatgpt.com", "o ChatGPT"),
    ("twitch", "https://www.twitch.tv", "a Twitch"),
];

/// Words that say "abre …" is about a thing, not an app ("abre a pasta", "abre uma aba").
const NOT_APPS: [&str; 30] = [
    "um",
    "uma",
    "meu",
    "minha",
    "meus",
    "minhas",
    "seu",
    "sua",
    "esse",
    "essa",
    "este",
    "esta",
    "isso",
    "isto",
    "aquele",
    "aquela",
    "pasta",
    "arquivo",
    "aba",
    "site",
    "pagina",
    "link",
    "janela",
    "documento",
    "foto",
    "video",
    "email",
    "mensagem",
    "conversa",
    "tela",
];

/// The sentence as an instant command, if it is one.
pub fn parse(text: &str) -> Option<Command> {
    let said = normalize(text);
    let said = said.as_str();
    volume(said).or_else(|| media(said)).or_else(|| power(said)).or_else(|| open(said))
}

/// What to say once the command ran, from the tool's output.
pub fn answer(command: &Command, output: &Value) -> String {
    match (command.tool, command.args["action"].as_str()) {
        ("media", Some("now")) => {
            let title = output["title"].as_str().unwrap_or_default().trim();
            let artist = output["artist"].as_str().unwrap_or_default().trim();
            let song = match (title.is_empty(), artist.is_empty()) {
                (true, _) => return "Não tem nada tocando agora.".into(),
                (false, true) => format!("“{title}”"),
                (false, false) => format!("“{title}”, de {artist}"),
            };
            if output["playing"].as_bool() == Some(true) {
                format!("Está tocando {song}.")
            } else {
                format!("Está pausada: {song}.")
            }
        }
        ("volume", Some("set" | "up" | "down")) => match output["level"].as_u64() {
            Some(level) => format!("Volume em {level}."),
            None => command.done.clone(),
        },
        _ => command.done.clone(),
    }
}

/// Lowercase, no accents, no punctuation, single spaces, without the name ("Aureola,"), politeness
/// ("por favor") and fillers ("aí").
pub fn normalize(text: &str) -> String {
    let plain: String = text
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_alphanumeric() || c == '%' => c,
            _ => ' ',
        })
        .collect();
    let mut words: Vec<&str> = plain.split_whitespace().collect();
    loop {
        let before = words.len();
        for lead in [
            &["ei", "aureola"][..],
            &["oi", "aureola"],
            &["o", "aureola"],
            &["a", "aureola"],
            &["paz", "aureola"],
            &["aureola"],
            &["por", "favor"],
        ] {
            if words.starts_with(lead) {
                words.drain(..lead.len());
            }
        }
        for tail in [&["por", "favor"][..], &["pra", "mim"], &["para", "mim"], &["ai"], &["aureola"]] {
            if words.ends_with(tail) {
                words.truncate(words.len() - tail.len());
            }
        }
        if words.len() == before {
            break;
        }
    }
    words.join(" ")
}

fn volume(said: &str) -> Option<Command> {
    let action = |action: &str, done: &str| Some(Command::new("volume", json!({"action": action}), done));
    match said {
        "aumenta o volume" | "aumentar o volume" | "aumenta volume" | "sobe o volume" | "aumenta o som"
        | "sobe o som" | "mais alto" => return action("up", "Aumentei o volume."),
        "abaixa o volume" | "abaixar o volume" | "baixa o volume" | "diminui o volume" | "diminuir o volume"
        | "abaixa volume" | "abaixa o som" | "diminui o som" | "mais baixo" => {
            return action("down", "Abaixei o volume.");
        }
        "muta" | "mutar" | "muta o som" | "silencia" | "silenciar" | "tira o som" | "mudo" => {
            return action("mute", "Som no mudo.");
        }
        "desmuta" | "desmutar" | "volta o som" | "liga o som" | "tira do mudo" => {
            return action("unmute", "O som voltou.");
        }
        // "max" is not the tool's: the agent turns it into the level for the hour (see `habits`).
        "volume no maximo"
        | "volume maximo"
        | "volume no talo"
        | "som no maximo"
        | "coloca o volume no maximo"
        | "poe o volume no maximo"
        | "bota o volume no maximo"
        | "deixa o volume no maximo"
        | "aumenta o volume no maximo"
        | "aumenta tudo"
        | "volume la em cima"
        | "som la em cima" => {
            return action("max", "Volume no máximo!");
        }
        _ => {}
    }
    // "volume 30", "volume em 30%", "coloca o volume no 30", "volume 30 por cento".
    let mut words: Vec<&str> = said.split_whitespace().collect();
    if let [verb, "o", "volume", ..] = words[..]
        && matches!(verb, "coloca" | "coloque" | "poe" | "bota" | "deixa" | "muda" | "ajusta")
    {
        words.drain(..2);
    }
    if words.ends_with(&["por", "cento"]) {
        words.truncate(words.len() - 2);
    }
    let level = match words[..] {
        ["volume", n] | ["volume", "em" | "para" | "pra" | "no" | "a", n] => n.trim_end_matches('%'),
        _ => return None,
    };
    let level: u32 = level.parse().ok().filter(|n| *n <= 100)?;
    Some(Command::new("volume", json!({"action": "set", "level": level}), format!("Volume em {level}.")))
}

fn media(said: &str) -> Option<Command> {
    let (action, done) = match said {
        "pausa" | "pausar" | "pause" | "pausa a musica" | "pausa o video" | "para a musica" | "para o video" => {
            ("pause", "Pausei.")
        }
        "play" | "toca" | "continua" | "continuar" | "despausa" | "continua a musica" | "volta a tocar"
        | "solta a musica" | "da play" => ("play", "Pronto, tocando."),
        "proxima" | "proxima musica" | "pula" | "pula a musica" | "pula essa" | "passa a musica" | "passa" | "next"
        | "avanca a musica" => ("next", "Próxima."),
        "anterior" | "musica anterior" | "volta a musica" | "volta uma musica" | "a anterior" | "volta uma" => {
            ("previous", "Voltei uma.")
        }
        "que musica e essa"
        | "qual musica e essa"
        | "que musica e esta"
        | "qual e essa musica"
        | "que musica ta tocando"
        | "qual musica ta tocando"
        | "que musica esta tocando"
        | "o que ta tocando"
        | "o que esta tocando"
        | "qual e a musica"
        | "que som e esse" => ("now", ""),
        _ => return None,
    };
    Some(Command::new("media", json!({"action": action}), done))
}

fn power(said: &str) -> Option<Command> {
    let (action, done) = match said {
        "bloqueia a tela"
        | "bloquear a tela"
        | "bloqueia o pc"
        | "bloqueia o computador"
        | "trava a tela"
        | "trava o pc"
        | "trava o computador" => ("lock", "Bloqueado."),
        "desliga a tela" | "desligar a tela" | "apaga a tela" | "desliga o monitor" | "desliga o ecra" => {
            ("screen_off", "Desligando a tela.")
        }
        _ => return None,
    };
    Some(Command::new("power", json!({"action": action}), done))
}

/// "abre o Spotify": a known site in Aureola's browser, else an app by name.
fn open(said: &str) -> Option<Command> {
    let mut words: Vec<&str> = said.split_whitespace().collect();
    if !matches!(words.first(), Some(&("abre" | "abrir" | "abra"))) {
        return None;
    }
    words.remove(0);
    let article = match words.first() {
        Some(&a @ ("o" | "a" | "os" | "as")) => {
            words.remove(0);
            Some(a)
        }
        _ => None,
    };
    let fine = !words.is_empty()
        && words.len() <= 3
        && !words.iter().any(|w| matches!(*w, "e" | "no" | "na" | "com" | "pra" | "para" | "de" | "do" | "da"))
        && !NOT_APPS.contains(&words[0])
        && words.iter().all(|w| w.chars().all(char::is_alphanumeric));
    if !fine {
        return None;
    }
    let name = words.join(" ");
    if let Some((_, url, shown)) = SITES.iter().find(|(site, _, _)| *site == name) {
        return Some(Command::new("browser_open", json!({"url": url}), format!("Abri {shown}.")));
    }
    let shown: Vec<String> = words
        .iter()
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
        })
        .collect();
    let shown = shown.join(" ");
    let done = match article {
        Some(article) => format!("Abri {article} {shown}."),
        None => format!("Abri {shown}."),
    };
    Some(Command { opens: true, ..Command::new("launch", json!({"app": name}), done) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(text: &str) -> Option<(&'static str, Value)> {
        parse(text).map(|c| (c.tool, c.args))
    }

    #[test]
    fn volume_commands() {
        assert_eq!(call("volume 30"), Some(("volume", json!({"action": "set", "level": 30}))));
        assert_eq!(call("Volume em 45%"), Some(("volume", json!({"action": "set", "level": 45}))));
        assert_eq!(call("coloca o volume no 20 por cento"), Some(("volume", json!({"action": "set", "level": 20}))));
        assert_eq!(call("aumenta o volume"), Some(("volume", json!({"action": "up"}))));
        assert_eq!(call("abaixa o volume"), Some(("volume", json!({"action": "down"}))));
        assert_eq!(call("muta"), Some(("volume", json!({"action": "mute"}))));
        assert_eq!(call("volta o som"), Some(("volume", json!({"action": "unmute"}))));
        assert_eq!(call("põe o volume no máximo aí"), Some(("volume", json!({"action": "max"}))));
        assert_eq!(call("Volume no talo!"), Some(("volume", json!({"action": "max"}))));
        assert_eq!(call("volume 150"), None);
        assert_eq!(call("volume alto"), None);
        assert_eq!(call("o que é volume?"), None);
    }

    #[test]
    fn music_commands() {
        assert_eq!(call("Aureola, pausa a música por favor."), Some(("media", json!({"action": "pause"}))));
        assert_eq!(call("próxima"), Some(("media", json!({"action": "next"}))));
        assert_eq!(call("volta a música"), Some(("media", json!({"action": "previous"}))));
        assert_eq!(call("continua"), Some(("media", json!({"action": "play"}))));
        assert_eq!(call("Que música é essa?"), Some(("media", json!({"action": "now"}))));
        assert_eq!(call("toca rock"), None);
        assert_eq!(call("pausa e abre o spotify"), None);
    }

    #[test]
    fn screen_commands() {
        assert_eq!(call("bloqueia a tela"), Some(("power", json!({"action": "lock"}))));
        assert_eq!(call("desliga a tela"), Some(("power", json!({"action": "screen_off"}))));
        assert_eq!(call("desliga o pc"), None);
    }

    #[test]
    fn opening_apps_and_sites() {
        let youtube = parse("abre o youtube").unwrap();
        assert_eq!((youtube.tool, youtube.args), ("browser_open", json!({"url": "https://www.youtube.com"})));
        assert_eq!(youtube.done, "Abri o YouTube.");
        let spotify = parse("Abre o Spotify.").unwrap();
        assert_eq!((spotify.tool, &spotify.args, spotify.opens), ("launch", &json!({"app": "spotify"}), true));
        assert_eq!(spotify.done, "Abri o Spotify.");
        assert_eq!(call("abre a calculadora"), Some(("launch", json!({"app": "calculadora"}))));
        assert_eq!(call("abre o Spotify e toca rock"), None);
        assert_eq!(call("abre um site de receitas"), None);
        assert_eq!(call("abre a pasta downloads"), None);
        assert_eq!(call("abre o meu email no navegador"), None);
        assert_eq!(call("abre"), None);
    }

    #[test]
    fn answers_say_what_happened() {
        let now = parse("que música é essa").unwrap();
        let playing = json!({"playing": true, "title": "Tempo Perdido", "artist": "Legião Urbana"});
        assert_eq!(answer(&now, &playing), "Está tocando “Tempo Perdido”, de Legião Urbana.");
        assert_eq!(answer(&now, &json!({"playing": false})), "Não tem nada tocando agora.");
        let up = parse("aumenta o volume").unwrap();
        assert_eq!(answer(&up, &json!({"level": 60, "muted": false})), "Volume em 60.");
        assert_eq!(answer(&parse("pausa").unwrap(), &json!({"done": "pause"})), "Pausei.");
    }
}
