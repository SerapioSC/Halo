//! Every word the window shows, in one place (Brazilian Portuguese for now), plus number
//! formatting.

pub const PLACEHOLDER: &str = "";
/// Under the greeting on the home screen.
pub const START_HINT: &str = "Para começar, diga \"Auréola\" ou só comece a conversar.";

/// The home screen's greeting, by the hour: "Boa noite, Anthony." (the name is Windows' user name,
/// when it reads as one).
pub fn greeting() -> String {
    let secs = aureola_core::time::unix_secs(std::time::SystemTime::now()) + aureola_core::time::local_offset_secs();
    let hour = secs.rem_euclid(86_400) / 3600;
    let part = match hour {
        5..=11 => "Bom dia",
        12..=17 => "Boa tarde",
        _ => "Boa noite",
    };
    match first_name(&std::env::var("USERNAME").unwrap_or_default()) {
        Some(name) => format!("{part}, {name}."),
        None => format!("{part}."),
    }
}

/// "anthony" or "Anthony.Serapio" is "Anthony"; "Admin", "user01" or "" is none.
fn first_name(user: &str) -> Option<String> {
    let first: String = user.split(['.', ' ', '_', '-']).next()?.to_string();
    let generic = ["admin", "administrador", "administrator", "user", "usuario", "usuário", "pc", "dono", "aluno"];
    if first.chars().count() < 2
        || !first.chars().all(char::is_alphabetic)
        || generic.contains(&first.to_lowercase().as_str())
    {
        return None;
    }
    let mut letters = first.chars();
    let head = letters.next()?.to_uppercase().collect::<String>();
    Some(head + &letters.as_str().to_lowercase())
}
pub const THINKING: &str = "Pensando…";
/// Under an answer done on the PC alone ("volume 30"): no model, no request.
pub const INSTANT: &str = "Instantâneo, sem gastar cota";
/// Under an answer from a command Aureola learned (`Comandos.md`).
pub const LEARNED: &str = "Comando gravado, sem gastar cota";
pub const RETRYING: &str = "Tentando de novo…";
pub const ANSWER_PLACEHOLDER: &str = "Escreva sua resposta";
pub const ANSWER_HINT: &str = "Clique numa opção ou escreva sua resposta embaixo.";
pub const OFFLINE: &str = "O cérebro da Auréola parou. Feche e abra a Auréola de novo.";
pub const SEND: &str = "Enviar";
pub const STOP: &str = "Parar";
pub const STOP_HINT: &str = "Parar (Ctrl+.)";
pub const NEW_CHAT_HINT: &str = "Nova conversa (Ctrl+N)";
pub const CODE_HINT: &str = "Abrir o editor de código";
/// What the code button asks for.
pub const CODE_ASK: &str = "Abre o VS Code";
pub const SEND_HINT: &str = "Enviar (Enter). Shift+Enter quebra a linha.";

// Dictation (the microphone button).
pub const MIC: &str = "Ditar";
pub const MIC_HINT: &str = "Falar em vez de digitar (Ctrl+M)";
pub const ATTACH_HINT: &str = "Mostrar arquivos à Auréola (ou arraste, ou cole com Ctrl+V)";
pub const DROP_PLACEHOLDER: &str = "Solte aqui para mostrar à Auréola";
pub const ATTACHED_ONLY: &str = "Veja o que anexei.";
pub const REMOVE_FILE: &str = "Tirar";
pub const MIC_STOP_HINT: &str = "Parar de ouvir (Ctrl+M)";
pub const LISTEN_PLACEHOLDER: &str = "Pode falar…";
pub const VOICE_STARTING: &str = "Ligando o microfone…";
pub const PHONE_HINT: &str = "Usar a Auréola pelo celular";
pub const CHAT_SHOW: &str = "Abrir o chat";
pub const CHAT_HIDE: &str = "Fechar o chat (só a orb)";
pub const ORB_TALK: &str = "Toque para falar";
pub const ORB_IDLE: &str = "Diga \"Auréola\" ou toque na orb";
pub const ORB_MUTED: &str = "Microfone mudo. Toque na orb para falar.";
pub const ORB_LISTENING: &str = "Ouvindo…";
pub const ORB_THINKING: &str = "Pensando…";
pub const ORB_WORKING: &str = "Trabalhando nisso…";
pub const MUTE: &str = "Deixar o microfone mudo";
pub const UNMUTE: &str = "Ligar o microfone";
pub const WAKE_ON_HINT: &str = "Chamar pela voz: diga \"Auréola\" e fale (ligado)";
pub const WAKE_OFF_HINT: &str = "Chamar pela voz: diga \"Auréola\" e fale (desligado)";
pub const MINI_HINT: &str = "Mini-orb flutuante (clique na orb para voltar)";
pub const WAKE_FAILED: &str = "Não consigo ficar esperando você dizer \"Auréola\"";
pub const WAKE_NO_SPEECH: &str = "o reconhecimento de fala em português do Windows não está disponível";
pub const VOICE_FINISHING: &str = "Escrevendo as últimas palavras…";
pub const MIC_NONE: &str = "Nenhum microfone encontrado. Conecte um e tente de novo.";
pub const MIC_FAILED: &str = "Não consegui abrir o microfone";
pub const MIC_BLOCKED: &str = "O Windows não deixou a Auréola usar o microfone. Libere em Configurações > Privacidade e segurança > Microfone (\"Permitir que aplicativos da área de trabalho acessem o microfone\").";
pub const VOICE_KEY: &str = "O ditado usa a sua chave do Gemini, e ela não foi aceita ou não está configurada.";
pub const VOICE_QUOTA: &str = "O ditado chegou ao limite do Gemini por agora. Tente de novo daqui a pouco.";
pub const VOICE_OFFLINE: &str = "Sem conexão com o Gemini para o ditado. Confira a internet.";
pub const VOICE_NO_ANSWER: &str = "O Gemini não respondeu ao ditado. Tente de novo.";
pub const VOICE_CLOSED: &str = "O Gemini encerrou o ditado antes da hora.";
pub const VOICE_REFUSED: &str = "O Gemini recusou o ditado";
pub const ALLOW: &str = "Permitir";
pub const DENY: &str = "Negar";
pub const CANCELLED: &str = "Você parou este pedido.";
pub const FAILED: &str = "Algo deu errado.";
pub const UPDATE: &str = "Atualizar";
pub const UPDATE_HINT: &str = "Há uma versão nova da Auréola. Clique para reiniciar nela.";

pub const BROWSER_SHOW: &str = "Abrir o navegador da Auréola";
pub const BROWSER_HIDE: &str = "Fechar o navegador";
pub const BROWSER_BACK: &str = "Voltar";
pub const BROWSER_FORWARD: &str = "Avançar";
pub const BROWSER_RELOAD: &str = "Recarregar";
pub const BROWSER_STOP: &str = "Parar de carregar";
pub const BROWSER_NEW_TAB: &str = "Nova aba (Ctrl+T)";
pub const BROWSER_CLOSE_TAB: &str = "Fechar aba (Ctrl+W)";
pub const BROWSER_NEW_TAB_TITLE: &str = "Nova aba";
pub const BROWSER_AUREOLA_HERE: &str = "A Auréola está usando esta aba";
pub const MINIMIZE: &str = "Minimizar";
pub const MAXIMIZE: &str = "Maximizar";
pub const RESTORE: &str = "Restaurar";
pub const CLOSE: &str = "Fechar";
pub const BROWSER_ADDRESS: &str = "Endereço do site ou pesquisa";
pub const BROWSER_STARTING: &str = "Abrindo o navegador…";
pub const BROWSER_FAILED: &str = "O navegador não abriu.";

pub const KEY_TITLE: &str = "Falta a chave do Gemini";
pub const KEY_BODY: &str = "A Auréola pensa com o Gemini, do Google. Crie uma chave grátis e cole aqui: ela fica \
                            guardada no Gerenciador de Credenciais do Windows, nunca em arquivo. Uma chave do \
                            Claude, da OpenAI ou da DeepSeek também serve.";
pub const KEY_GET: &str = "Criar uma chave no Google AI Studio";
pub const KEY_URL: &str = "https://aistudio.google.com/apikey";
pub const KEY_PLACEHOLDER: &str = "Cole a chave aqui";
pub const KEY_SAVE: &str = "Salvar";

pub fn approval_title(tool: &str) -> String {
    format!("{}: posso continuar?", tool_name(tool))
}

/// While Aureola waits for Gemini: the seconds left, or "now" once they are up.
pub fn gemini_busy(seconds: u64) -> String {
    if seconds == 0 { RETRYING.into() } else { format!("Gemini ocupado, tento de novo em {seconds} s") }
}

/// One step of Aureola's work as the conversation shows it: its icon, what Aureola is doing (or did), and a
/// short detail (the site, the file, the text typed).
pub fn step(tool: &str, args: &serde_json::Value, summary: &str, running: bool) -> (char, String, String) {
    use crate::theme::glyph;
    let arg = |key: &str| args[key].as_str().unwrap_or_default().to_string();
    let quoted = || quoted(summary).unwrap_or_default();
    let (icon, doing, done, detail): (char, &str, &str, String) = match tool {
        "browser_open" => {
            let new_tab = if args["new_tab"].as_bool().unwrap_or(false) { " · nova aba" } else { "" };
            (glyph::GLOBE, "Abrindo", "Abriu", format!("{}{new_tab}", site(&arg("url"))))
        }
        "browser_read" => (glyph::EYE, "Lendo a página", "Leu a página", String::new()),
        "browser_click" => (glyph::POINTER, "Clicando", "Clicou", quoted()),
        "browser_type" => {
            let enter = if args["submit"].as_bool().unwrap_or(false) { " ⏎" } else { "" };
            (glyph::KEYBOARD, "Escrevendo", "Escreveu", format!("\"{}\"{enter}", short(&arg("text"), 48)))
        }
        "browser_press" => (glyph::KEYBOARD, "Apertando", "Apertou", arg("key")),
        "browser_scroll" if arg("direction") == "up" => {
            (glyph::UP, "Subindo a página", "Subiu a página", String::new())
        }
        "browser_scroll" => (glyph::DOWN, "Descendo a página", "Desceu a página", String::new()),
        "browser_back" => (glyph::BACK, "Voltando", "Voltou", String::new()),
        "browser_tabs" => match arg("action").as_str() {
            "switch" => (glyph::TABS, "Trocando de aba", "Trocou de aba", String::new()),
            "close" => (glyph::TABS, "Fechando aba", "Fechou aba", String::new()),
            _ => (glyph::TABS, "Vendo as abas", "Viu as abas", String::new()),
        },
        "list_dir" => (glyph::FOLDER, "Abrindo pasta", "Abriu pasta", file(&arg("path"))),
        "find_files" => {
            (glyph::SEARCH, "Procurando arquivos", "Procurou arquivos", first(args, &["pattern", "name", "root"]))
        }
        "read_file" => (glyph::DOCUMENT, "Lendo", "Leu", file(&arg("path"))),
        "remember" => (glyph::LIBRARY, "Anotando na memória", "Anotou na memória", short(&arg("fact"), 48)),
        "recall" => (glyph::SEARCH, "Lembrando", "Lembrou", format!("\"{}\"", short(&arg("query"), 40))),
        "forget" => (glyph::DELETE, "Esquecendo", "Esqueceu", format!("\"{}\"", short(&arg("query"), 40))),
        "search_text" => {
            (glyph::SEARCH, "Procurando texto", "Procurou texto", first(args, &["query", "pattern", "text"]))
        }
        "write_file" => (glyph::EDIT, "Escrevendo arquivo", "Escreveu arquivo", file(&arg("path"))),
        "make_dir" => (glyph::FOLDER, "Criando pasta", "Criou pasta", file(&arg("path"))),
        "copy_path" => (glyph::COPY, "Copiando", "Copiou", file(&first(args, &["source", "from", "path"]))),
        "move_path" => (glyph::MOVE, "Movendo", "Moveu", file(&first(args, &["source", "from", "path"]))),
        "delete_path" => (glyph::DELETE, "Mandando para a Lixeira", "Mandou para a Lixeira", file(&arg("path"))),
        "undo" => (glyph::UNDO, "Desfazendo", "Desfez", String::new()),
        "run_shell" => (glyph::TERMINAL, "Rodando comando", "Rodou comando", short(&arg("command"), 60)),
        "edit_file" => (glyph::CODE, "Editando", "Editou", file(&arg("path"))),
        "run_check" => {
            let what = match arg("check").as_str() {
                "test" => ("Testando", "Testou"),
                "lint" => ("Revisando o código", "Revisou o código"),
                _ if args["command"].is_string() => ("Rodando", "Rodou"),
                _ => ("Compilando", "Compilou"),
            };
            let detail = if args["command"].is_string() { short(&arg("command"), 60) } else { file(&arg("path")) };
            (glyph::PLAY, what.0, what.1, detail)
        }
        "git" => {
            let action = arg("action");
            let detail = match action.as_str() {
                "commit" => format!("commit \"{}\"", short(arg("message").lines().next().unwrap_or_default(), 48)),
                "create_branch" | "switch" | "show" => format!("{action} {}", arg("name")),
                _ => action.replace('_', " "),
            };
            (glyph::SYNC, "Git", "Git", detail)
        }
        "project" => match arg("action").as_str() {
            "note" => (glyph::EDIT, "Anotando no projeto", "Anotou no projeto", short(&arg("text"), 48)),
            "list" => (glyph::LIBRARY, "Vendo os projetos", "Viu os projetos", String::new()),
            "forget" => (glyph::LIBRARY, "Esquecendo projeto", "Esqueceu projeto", arg("project")),
            _ => (glyph::LIBRARY, "Abrindo projeto", "Abriu projeto", file(&arg("project"))),
        },
        "list_windows" => (glyph::WINDOW, "Vendo as janelas", "Viu as janelas", String::new()),
        "launch" => (glyph::OPEN, "Abrindo", "Abriu", first(args, &["app", "path", "url"])),
        "window" => (glyph::WINDOW, "Mexendo na janela", "Mexeu na janela", arg("window")),
        "screen" => (glyph::EYE, "Lendo a tela", "Leu a tela", arg("window")),
        "click" => (glyph::POINTER, "Clicando", "Clicou", quoted()),
        "type_text" => (glyph::KEYBOARD, "Digitando", "Digitou", format!("\"{}\"", short(&arg("text"), 48))),
        "press_keys" => (glyph::KEYBOARD, "Teclando", "Teclou", arg("keys")),
        "set_value" => (glyph::EDIT, "Preenchendo", "Preencheu", short(&arg("value"), 48)),
        "processes" => (glyph::SETTINGS, "Vendo processos", "Viu os processos", String::new()),
        "power" => (glyph::POWER, "Energia", "Energia", arg("action")),
        "volume" => (glyph::VOLUME, "Mexendo no volume", "Mexeu no volume", arg("action")),
        "media" => {
            let what = match args["action"].as_str().unwrap_or_default() {
                "play" => "tocar",
                "pause" => "pausar",
                "toggle" => "tocar ou pausar",
                "next" => "próxima",
                "previous" => "anterior",
                "now" => "o que está tocando",
                _ => "",
            };
            (glyph::PLAY, "Mexendo na música", "Mexeu na música", what.to_string())
        }
        "clipboard" => (glyph::COPY, "Área de transferência", "Área de transferência", arg("action")),
        "research" => {
            let count = args["tasks"].as_array().map_or(0, Vec::len);
            let who = if count == 1 { "1 ajudante".to_string() } else { format!("{count} ajudantes") };
            (glyph::SEARCH, "Pesquisando", "Pesquisou", who)
        }
        other => (glyph::SETTINGS, tool_name(other), tool_name(other), short(summary, 60)),
    };
    let verb = if running { format!("{doing}…") } else { done.to_string() };
    // A research helper's step says whose it is.
    let detail = match args["_helper"].as_u64() {
        Some(number) if detail.is_empty() => format!("ajudante {number}"),
        Some(number) => format!("ajudante {number} · {detail}"),
        None => detail,
    };
    (icon, verb, detail)
}

/// The line that stands for a finished run of steps: "6 passos · 12 s".
pub const NEW_CHAT: &str = "Nova conversa";
pub const NO_CHATS: &str = "Suas conversas aparecem aqui.";
pub const SEARCH_HINT: &str = "Buscar nas conversas…";
pub const NO_MATCHES: &str = "Nada encontrado.";
pub const UNTITLED: &str = "Conversa sem título";
pub const DELETE_HINT: &str = "Apagar esta conversa";
pub const DELETE_CONFIRM: &str = "Apagar?";
pub const DELETE_CONFIRM_HINT: &str = "Clique de novo para apagar (não dá para desfazer)";
pub const SIDE_SHOW: &str = "Mostrar as conversas (Ctrl+Shift+S)";
pub const SIDE_HIDE: &str = "Esconder as conversas (Ctrl+Shift+S)";
pub const GROUP_TODAY: &str = "Hoje";
pub const GROUP_YESTERDAY: &str = "Ontem";
pub const GROUP_WEEK: &str = "Últimos 7 dias";
pub const GROUP_MONTH: &str = "Últimos 30 dias";
pub const GROUP_OLDER: &str = "Mais antigas";

pub const COPY: &str = "Copiar";
pub const COPIED: &str = "Copiado";
pub const ASK_AGAIN: &str = "Pedir de novo";

pub const SHOW_CHANGES: &str = "Ver alterações";
pub const HIDE_CHANGES: &str = "Esconder";

/// "Alterou 3 arquivos".
pub fn files_changed(count: usize) -> String {
    if count == 1 { "Alterou 1 arquivo".to_string() } else { format!("Alterou {count} arquivos") }
}

/// Under a long change: "… mais 120 linhas".
pub fn more_lines(count: usize) -> String {
    if count == 1 { "… mais 1 linha".to_string() } else { format!("… mais {count} linhas") }
}

pub fn steps_done(count: usize, ms: Option<u64>) -> String {
    let steps = if count == 1 { "1 passo".to_string() } else { format!("{count} passos") };
    match ms {
        Some(ms) => format!("{steps} · {}", duration(ms)),
        None => steps,
    }
}

/// The site of an address: "https://www.meta.ai/chat?x" → "meta.ai/chat".
pub fn site(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let rest = rest.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    short(rest, 48)
}

/// The last part of a path.
fn file(path: &str) -> String {
    let name = path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(path);
    short(name, 48)
}

fn first(args: &serde_json::Value, keys: &[&str]) -> String {
    keys.iter().find_map(|k| args[*k].as_str().filter(|s| !s.is_empty())).map(|s| short(s, 48)).unwrap_or_default()
}

/// What a summary has between its first and last double quote: `click "Entrar"` → `"Entrar"`.
fn quoted(summary: &str) -> Option<String> {
    let (start, end) = (summary.find('"')?, summary.rfind('"')?);
    (end > start).then(|| summary[start..=end].to_string())
}

pub fn short(text: &str, max: usize) -> String {
    let flat = text.replace(['\n', '\r'], " ");
    if flat.chars().count() > max { format!("{}…", flat.chars().take(max - 1).collect::<String>()) } else { flat }
}

/// A duration as people read it: "0,8 s", "12 s", "1 min 5 s".
pub fn duration(ms: u64) -> String {
    match ms {
        0..10_000 => format!("{:.1} s", ms as f64 / 1000.0).replace('.', ","),
        10_000..60_000 => format!("{} s", ms / 1000),
        _ => format!("{} min {} s", ms / 60_000, ms % 60_000 / 1000),
    }
}

/// The tools' names as people say them.
pub fn tool_name(tool: &str) -> &str {
    match tool {
        "list_dir" => "Listar pasta",
        "find_files" => "Procurar arquivos",
        "read_file" => "Ler arquivo",
        "search_text" => "Procurar texto",
        "run_shell" => "PowerShell",
        "edit_file" => "Editar arquivo",
        "run_check" => "Compilar e testar",
        "git" => "Git",
        "project" => "Projeto",
        "remember" => "Anotar na memória",
        "recall" => "Lembrar",
        "forget" => "Esquecer",
        "write_file" => "Escrever arquivo",
        "move_path" => "Mover",
        "copy_path" => "Copiar",
        "delete_path" => "Mandar para a Lixeira",
        "make_dir" => "Criar pasta",
        "undo" => "Desfazer",
        "list_windows" => "Ver janelas",
        "launch" => "Abrir",
        "window" => "Janela",
        "screen" => "Ler a tela",
        "click" => "Clicar",
        "type_text" => "Digitar",
        "press_keys" => "Teclas",
        "set_value" => "Preencher",
        "processes" => "Processos",
        "power" => "Energia",
        "volume" => "Volume",
        "media" => "Música",
        "clipboard" => "Área de transferência",
        "browser_open" => "Abrir site",
        "browser_read" => "Ler a página",
        "browser_click" => "Clicar na página",
        "browser_type" => "Escrever na página",
        "browser_press" => "Tecla na página",
        "browser_scroll" => "Rolar a página",
        "browser_back" => "Voltar a página",
        "browser_tabs" => "Abas",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_greeting_takes_a_name_only_when_it_reads_as_one() {
        assert_eq!(first_name("anthony"), Some("Anthony".to_string()));
        assert_eq!(first_name("Anthony.Serapio"), Some("Anthony".to_string()));
        assert_eq!(first_name("Admin"), None);
        assert_eq!(first_name("user01"), None);
        assert_eq!(first_name(""), None);
    }

    #[test]
    fn a_wait_that_is_over_says_so() {
        assert_eq!(gemini_busy(3), "Gemini ocupado, tento de novo em 3 s");
        assert_eq!(gemini_busy(0), RETRYING);
    }
}
