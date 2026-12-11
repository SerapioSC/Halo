//! Text snippets (atalhos de texto): "salva meu pix: …" keeps a text under a name, "cola meu pix"
//! types it where the user was typing. Kept in `Atalhos.md` (the vault's root), one `## name`
//! section each, so the user can edit them by hand; read again on every use. Never passwords,
//! codes or keys: those are refused.

use std::path::PathBuf;

use crate::instant::normalize;

const HEADER: &str = "# Atalhos\n\nTextos que a Auréola cola onde você está digitando: diga \"cola meu pix\". Cada \
                      atalho é um título `## nome` e o texto embaixo. Senhas e códigos não ficam aqui.\n";

/// What the user asked, understood on the PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Keep `text` under `name`; `None`: the text on the clipboard.
    Save {
        name: String,
        text: Option<String>,
    },
    Paste(String),
    List,
    Delete(String),
}

pub struct Snippets {
    path: PathBuf,
}

impl Snippets {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Every snippet, as the file has them: (name, text).
    pub fn all(&self) -> Vec<(String, String)> {
        read(&std::fs::read_to_string(&self.path).unwrap_or_default())
    }

    pub fn names(&self) -> Vec<String> {
        self.all().into_iter().map(|(name, _)| name).collect()
    }

    pub fn get(&self, name: &str) -> Option<String> {
        let wanted = normalize(name);
        self.all().into_iter().find(|(n, _)| normalize(n) == wanted).map(|(_, text)| text)
    }

    /// Keeps (or replaces) a snippet. Refuses what looks like a password or key.
    pub fn save(&self, name: &str, text: &str) -> Result<(), String> {
        let (name, text) = (name.trim(), text.trim());
        if text.is_empty() {
            return Err("o texto está vazio".into());
        }
        if let Some(why) = secret(name, text) {
            return Err(why.into());
        }
        let wanted = normalize(name);
        let mut all = self.all();
        match all.iter_mut().find(|(n, _)| normalize(n) == wanted) {
            Some(found) => found.1 = text.to_string(),
            None => all.push((name.to_string(), text.to_string())),
        }
        self.write(&all)
    }

    pub fn delete(&self, name: &str) -> bool {
        let wanted = normalize(name);
        let mut all = self.all();
        let before = all.len();
        all.retain(|(n, _)| normalize(n) != wanted);
        all.len() != before && self.write(&all).is_ok()
    }

    fn write(&self, all: &[(String, String)]) -> Result<(), String> {
        let mut text = HEADER.to_string();
        for (name, body) in all {
            text.push_str(&format!("\n## {name}\n\n{body}\n"));
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        aureola_core::fs::atomic_write(&self.path, text.as_bytes()).map_err(|e| e.to_string())
    }

    /// The list, in words.
    pub fn describe_all(&self) -> String {
        let all = self.all();
        if all.is_empty() {
            return "Você ainda não tem atalhos. Diga, por exemplo: \"salva meu pix: …\".".into();
        }
        let mut text = String::from("Seus atalhos:");
        for (name, body) in &all {
            let first = body.lines().next().unwrap_or_default();
            let mut shown: String = first.chars().take(40).collect();
            if first.chars().count() > 40 || body.lines().count() > 1 {
                shown.push('…');
            }
            text.push_str(&format!("\n- {name}: {shown}"));
        }
        text.push_str("\n\nPara usar, diga \"cola meu …\" com o nome.");
        text
    }
}

/// `## name` sections, in order; the text keeps its lines, without the blank ones around it.
fn read(file: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in file.lines() {
        if let Some(name) = line.strip_prefix("## ") {
            out.push((name.trim().to_string(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    out.into_iter()
        .map(|(name, body)| (name, body.trim().to_string()))
        .filter(|(name, body)| !name.is_empty() && !body.is_empty())
        .collect()
}

/// Why a snippet looks like a secret, if it does.
fn secret(name: &str, text: &str) -> Option<&'static str> {
    let name = normalize(name);
    let words: Vec<&str> = name.split_whitespace().collect();
    let secret_words =
        ["senha", "senhas", "password", "token", "codigo", "cvv", "cvc", "pin", "secret", "segredo", "otp", "2fa"];
    if words.iter().any(|w| secret_words.contains(w)) || name.contains("api key") || name.contains("chave api") {
        return Some("não guardo senhas, códigos nem chaves secretas");
    }
    let t = text.trim();
    let prefixes = ["sk-", "sk_", "AIza", "ghp_", "gho_", "github_pat_", "xox", "eyJ", "AKIA"];
    if prefixes.iter().any(|p| t.starts_with(p)) || t.contains("PRIVATE KEY") {
        return Some("isso parece uma chave secreta, e eu não guardo chaves");
    }
    let uuid = t.len() == 36
        && t.char_indices().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { c == '-' } else { c.is_ascii_hexdigit() });
    let keyish = t.len() >= 32
        && !t.contains(char::is_whitespace)
        && !t.contains('@')
        && t.chars().any(|c| c.is_ascii_alphabetic())
        && t.chars().any(|c| c.is_ascii_digit());
    (keyish && !uuid).then_some("isso parece uma chave secreta, e eu não guardo chaves")
}

/// Leading "meu", "minha", "o atalho"… off a name.
fn bare_name(said: &str) -> String {
    let mut name = said.trim().trim_matches(|c: char| c == '"' || c == '“' || c == '”').trim().to_string();
    loop {
        let lower = name.to_lowercase();
        let lead = ["como ", "o atalho ", "atalho ", "meu ", "minha ", "meus ", "minhas ", "o ", "a ", "os ", "as "]
            .into_iter()
            .find(|lead| lower.starts_with(lead));
        match lead {
            Some(lead) => name = name[lead.len()..].trim_start().to_string(),
            None => return name.trim_end_matches(['.', '!', '?']).trim().to_string(),
        }
    }
}

/// The order in what the user said, if it is one. `known`: the names saved (pasting, changing and
/// deleting only work on those, so "muda o volume para 30" stays someone else's).
pub fn parse(text: &str, known: &[String]) -> Option<Order> {
    let raw = text.trim();
    // "Aureola, " off the front, keeping the text's case after it.
    let raw = ["aureola", "auréola"]
        .iter()
        .find(|name| raw.get(..name.len()).is_some_and(|lead| lead.to_lowercase() == **name))
        .map_or(raw, |name| raw[name.len()..].trim_start_matches([',', ' ', ':']));
    let lower = raw.to_lowercase();
    let is_known = |name: &str| {
        let wanted = normalize(name);
        !wanted.is_empty() && known.iter().any(|k| normalize(k) == wanted)
    };
    // Lowercasing Portuguese keeps byte lengths, so positions in `lower` are positions in `raw`.
    let same = lower.len() == raw.len();

    for verb in ["salva ", "salvar ", "salve ", "guarda ", "guardar ", "guarde "] {
        let Some(rest) = lower.strip_prefix(verb) else { continue };
        if (rest.contains("copiei") || rest.contains("copiado")) && rest.contains(" como ") {
            let at = lower.rfind(" como ")? + " como ".len();
            let name = bare_name(if same { &raw[at..] } else { &lower[at..] });
            return (!name.is_empty() && name.split_whitespace().count() <= 4)
                .then_some(Order::Save { name, text: None });
        }
        let colon = raw.find(':')?;
        let name = bare_name(&raw[verb.len()..colon]);
        let value = raw[colon + 1..].trim().to_string();
        return (!name.is_empty() && name.split_whitespace().count() <= 4 && !value.is_empty())
            .then_some(Order::Save { name, text: Some(value) });
    }
    for verb in ["muda ", "mude ", "troca ", "troque ", "atualiza ", "atualize ", "altera ", "altere "] {
        let Some(rest) = lower.strip_prefix(verb) else { continue };
        let at = rest.find(" para ")?;
        let name = bare_name(&rest[..at]);
        let start = verb.len() + at + " para ".len();
        let value = if same { raw[start..].trim() } else { lower[start..].trim() };
        if is_known(&name) && !value.is_empty() {
            return Some(Order::Save { name, text: Some(value.to_string()) });
        }
        return None;
    }

    let said = normalize(raw);
    let lists = [
        "quais sao meus atalhos",
        "quais sao os meus atalhos",
        "quais os meus atalhos",
        "quais meus atalhos",
        "lista meus atalhos",
        "lista os atalhos",
        "mostra meus atalhos",
        "meus atalhos",
        "que atalhos voce tem",
        "quais atalhos voce tem",
    ];
    if lists.contains(&said.as_str()) {
        return Some(Order::List);
    }
    for lead in [
        "apaga o atalho ",
        "apagar o atalho ",
        "apague o atalho ",
        "remove o atalho ",
        "exclui o atalho ",
        "esquece o atalho ",
        "deleta o atalho ",
    ] {
        if let Some(name) = said.strip_prefix(lead) {
            return is_known(name).then(|| Order::Delete(name.to_string()));
        }
    }
    for lead in [
        "cola o atalho ",
        "cola meu ",
        "cola minha ",
        "cola o ",
        "cola a ",
        "cola ",
        "digita meu ",
        "digita minha ",
        "escreve meu ",
        "escreve minha ",
        "coloca meu ",
        "coloca minha ",
        "meu ",
        "minha ",
    ] {
        if let Some(name) = said.strip_prefix(lead)
            && is_known(name)
        {
            return Some(Order::Paste(name.to_string()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_user_says() {
        let known = vec!["pix".to_string(), "endereço".to_string()];
        assert_eq!(
            parse("Aureola, salva meu pix: 123.456.789-00", &known),
            Some(Order::Save { name: "pix".into(), text: Some("123.456.789-00".into()) })
        );
        assert_eq!(
            parse("salva como assinatura: Abraço, Anthonny", &[]),
            Some(Order::Save { name: "assinatura".into(), text: Some("Abraço, Anthonny".into()) })
        );
        assert_eq!(
            parse("salva o que eu copiei como Endereço", &[]),
            Some(Order::Save { name: "Endereço".into(), text: None })
        );
        assert_eq!(
            parse("muda meu endereço para Rua A, 10", &known),
            Some(Order::Save { name: "endereço".into(), text: Some("Rua A, 10".into()) })
        );
        assert_eq!(parse("muda o volume para 30", &known), None);
        assert_eq!(parse("cola meu pix", &known), Some(Order::Paste("pix".into())));
        assert_eq!(parse("meu endereço", &known), Some(Order::Paste("endereco".into())));
        assert_eq!(parse("cola meu telefone", &known), None, "not saved");
        assert_eq!(parse("quais são meus atalhos?", &known), Some(Order::List));
        assert_eq!(parse("apaga o atalho pix", &known), Some(Order::Delete("pix".into())));
        assert_eq!(parse("salva esse comando", &known), None, "learned commands keep theirs");
    }

    #[test]
    fn kept_in_a_note_and_never_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let snippets = Snippets::new(dir.path().join("Atalhos.md"));
        snippets.save("pix", "123.456.789-00").unwrap();
        snippets.save("endereço", "Rua A, 10\nCentro\nCapivari de Baixo").unwrap();
        snippets.save("Pix", "999").unwrap();
        assert_eq!(snippets.get("pix").as_deref(), Some("999"), "replaced");
        assert_eq!(snippets.get("endereco").as_deref(), Some("Rua A, 10\nCentro\nCapivari de Baixo"));
        let note = std::fs::read_to_string(dir.path().join("Atalhos.md")).unwrap();
        assert!(note.starts_with("# Atalhos"));
        assert!(note.contains("## endereço\n\nRua A, 10\nCentro"));
        // Edited by hand: read again.
        std::fs::write(dir.path().join("Atalhos.md"), format!("{note}\n## email\n\neu@exemplo.com\n")).unwrap();
        assert_eq!(snippets.names(), vec!["pix", "endereço", "email"]);
        assert!(snippets.describe_all().contains("- endereço: Rua A, 10…"));
        assert!(snippets.delete("PIX"));
        assert!(!snippets.delete("pix"));

        assert!(snippets.save("senha do banco", "abc123").is_err());
        assert!(snippets.save("chave", "sk-proj-abcdefghijklmnop").is_err());
        assert!(snippets.save("coisa", "a8F3kq92LmZx0pQ7wE4rT6yU1iO5sD3fG").is_err());
        assert!(snippets.save("chave pix", "123e4567-e89b-12d3-a456-426614174000").is_ok(), "a pix key is fine");
    }
}
