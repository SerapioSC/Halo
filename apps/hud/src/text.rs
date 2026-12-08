//! Every word the HUD shows, in one place (Brazilian Portuguese for now), plus number formatting.

pub const PLACEHOLDER: &str = "Peça algo ao Halo";
pub const THINKING: &str = "Pensando…";
pub const WRITING: &str = "Respondendo…";
pub const WAITING_APPROVAL: &str = "Esperando sua permissão";
pub const CONNECTING: &str = "Conectando…";
pub const OFFLINE: &str = "Halo desligado";
pub const START_HALO: &str = "Ligar o Halo";
pub const STOP: &str = "Parar";
pub const STOP_HINT: &str = "Parar (Ctrl+.)";
pub const ALLOW: &str = "Permitir";
pub const DENY: &str = "Negar";
pub const CANCELLED: &str = "Você parou este pedido.";
pub const MINI_HINT: &str = "Clique para abrir o Halo, arraste para mover, botão direito esconde";

pub const KEY_TITLE: &str = "O Halo precisa de uma chave da API do Gemini";
pub const KEY_BODY: &str =
    "A chave fica no Gerenciador de Credenciais do Windows, nunca em arquivo. Há um plano gratuito.";
pub const KEY_GET: &str = "Criar uma chave no Google AI Studio";
pub const KEY_URL: &str = "https://aistudio.google.com/apikey";
pub const KEY_PLACEHOLDER: &str = "Cole a chave aqui";
pub const KEY_SAVE: &str = "Salvar";

pub fn approval_title(tool: &str) -> String {
    format!("{} precisa da sua permissão", tool_name(tool))
}

pub fn gemini_busy(seconds: u64) -> String {
    format!("O Gemini está ocupado. Tento de novo em {seconds} s.")
}

pub fn today(spent: f64, limit: f64) -> String {
    format!("Hoje {} de {}", usd(spent), usd(limit))
}

/// The tools' names as people say them.
pub fn tool_name(tool: &str) -> &str {
    match tool {
        "list_dir" => "Listar pasta",
        "find_files" => "Procurar arquivos",
        "read_file" => "Ler arquivo",
        "search_text" => "Procurar texto",
        "run_shell" => "PowerShell",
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
        "clipboard" => "Área de transferência",
        other => other,
    }
}

/// US$ with enough decimals to be meaningful for tiny amounts, in Brazilian notation.
pub fn usd(value: f64) -> String {
    let digits = if value == 0.0 {
        2
    } else if value < 0.01 {
        4
    } else if value < 1.0 {
        3
    } else {
        2
    };
    let text = format!("{value:.digits$}");
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let frac = if frac.is_empty() { String::new() } else { format!(",{frac}") };
    format!("US$ {}{frac}", group(int))
}

/// 3210 -> "3.210".
pub fn count(value: u64) -> String {
    group(&value.to_string())
}

fn group(digits: &str) -> String {
    let (sign, digits) = digits.strip_prefix('-').map_or(("", digits), |d| ("-", d));
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    format!("{sign}{out}")
}

/// "2 passos, 3.210 tokens (1.024 em cache), US$ 0,0039"
pub fn run_summary(steps: u32, tokens: u64, cached: u64, cost: Option<f64>) -> String {
    let mut parts = vec![format!("{steps} {}", if steps == 1 { "passo" } else { "passos" })];
    if tokens > 0 {
        let cached = if cached > 0 { format!(" ({} em cache)", count(cached)) } else { String::new() };
        parts.push(format!("{} tokens{cached}", count(tokens)));
    }
    if let Some(cost) = cost {
        parts.push(usd(cost));
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_the_brazilian_way() {
        assert_eq!(usd(0.0), "US$ 0,00");
        assert_eq!(usd(0.0039), "US$ 0,0039");
        assert_eq!(usd(0.25), "US$ 0,250");
        assert_eq!(usd(1234.5), "US$ 1.234,50");
        assert_eq!(count(3210), "3.210");
        assert_eq!(count(12), "12");
        assert_eq!(run_summary(2, 3210, 1024, Some(0.0039)), "2 passos, 3.210 tokens (1.024 em cache), US$ 0,0039");
        assert_eq!(run_summary(1, 0, 0, None), "1 passo");
    }
}
