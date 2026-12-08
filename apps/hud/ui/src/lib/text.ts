// Every word the HUD shows, in one place (Brazilian Portuguese for now), plus number formatting.

const number = new Intl.NumberFormat("pt-BR");

export const t = {
  placeholder: "Peça algo ao Halo",
  send: "Enviar",
  stop: "Parar",
  stopHint: "Parar (Ctrl+.)",
  newConversation: "Nova conversa",
  newConversationHint: "Nova conversa (Ctrl+N)",
  toCorner: "Mandar para o canto",
  close: "Fechar",
  openPanel: "Abrir o Halo",

  ready: "Pronto",
  thinking: "Pensando…",
  writing: "Respondendo…",
  using: (what: string) => what,
  waitingApproval: "Esperando sua permissão",
  geminiBusy: (seconds: number) => `O Gemini está ocupado. Tento de novo em ${seconds} s.`,
  offline: "Sem conexão com o Halo",
  connecting: "Conectando ao Halo…",
  startHalo: "Ligar o Halo",

  approvalTitle: (tool: string) => `${toolName(tool)} precisa da sua permissão`,
  allow: "Permitir",
  allowHint: "Ctrl+Enter",
  deny: "Negar",
  denyHint: "Esc",
  allowed: "Permitido",
  denied: "Negado",

  cancelled: "Você parou este pedido.",
  emptyTitle: "O que o Halo pode fazer agora",
  examples: [
    "Liste os 10 maiores arquivos de Downloads",
    "Quanto espaço os vídeos ocupam na pasta Vídeos?",
    "Procure \"orçamento\" nos meus documentos",
  ],

  keyTitle: "O Halo precisa de uma chave da API do Gemini",
  keyBody:
    "A chave fica guardada no Gerenciador de Credenciais do Windows, nunca em arquivo. Há um plano gratuito.",
  keyGet: "Criar uma chave no Google AI Studio",
  keyPlaceholder: "Cole a chave aqui",
  keySave: "Salvar chave",
  keySaved: (masked: string) => `Chave salva (${masked}).`,

  today: (usd: string, limit: string) => `Hoje ${usd} de ${limit}`,
};

const toolNames: Record<string, string> = {
  list_dir: "Listar pasta",
  find_files: "Procurar arquivos",
  read_file: "Ler arquivo",
  search_text: "Procurar texto",
  run_shell: "PowerShell",
};

export function toolName(tool: string): string {
  return toolNames[tool] ?? tool;
}

/** US$ with enough decimals to be meaningful for tiny amounts. */
export function usd(value: number): string {
  const digits = value === 0 ? 2 : value < 0.01 ? 4 : value < 1 ? 3 : 2;
  return `US$ ${value.toLocaleString("pt-BR", { minimumFractionDigits: digits, maximumFractionDigits: digits })}`;
}

export function count(value: number): string {
  return number.format(value);
}

export function seconds(ms: number): string {
  if (ms < 1000) return `${Math.max(1, Math.round(ms / 100)) / 10} s`.replace(".", ",");
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0).replace(".", ",")} s`;
  const minutes = Math.floor(ms / 60_000);
  return `${minutes} min ${Math.round((ms % 60_000) / 1000)} s`;
}

/** "2 passos, 3.210 tokens (1.024 em cache), US$ 0,0039" */
export function runSummary(steps: number, tokens: number, cached: number, cost: number | null): string {
  const parts = [`${steps} ${steps === 1 ? "passo" : "passos"}`];
  if (tokens > 0) parts.push(`${count(tokens)} tokens${cached > 0 ? ` (${count(cached)} em cache)` : ""}`);
  if (cost !== null) parts.push(usd(cost));
  return parts.join(", ");
}
