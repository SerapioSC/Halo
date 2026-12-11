# Text snippets and PC health (design)

Approved by the user on 2026-12-11 ("pode seguir").

## Text snippets

- Saved on the PC, no model: "salva meu pix: …", "salva como assinatura: …" (the text after the colon, as typed),
  "salva o que eu copiei como endereço" (the clipboard's text, several lines), "muda meu endereço para …".
- Used: "cola meu pix" or just "meu pix" (when a snippet has that name): Aureola goes back to the window the user
  was in (`desktop::win::target(None)`: the front window that is not Aureola's, else the top one), puts the text on
  the clipboard, presses Ctrl+V, then puts the old clipboard text back. This is the `clipboard` tool's new
  `paste` action, run through the instant-command path (same events, no quota).
- "quais são meus atalhos?", "apaga o atalho pix".
- Kept in `Atalhos.md` at the vault's root (the data folder without a vault): `## name` then the text. The user
  may edit it; Aureola reads it each time.
- Never passwords, codes or secret keys: names like senha, token, código, cvv, pin, api key, and texts that
  look like keys (sk-, AIza, ghp_, eyJ…, private keys) are refused.

## PC health

- "o PC está lento?", "como está o PC?": an answer built on the PC from `pc_health` `report`: CPU and memory in
  use, the 5 programs using most memory (summed per program), free space per fixed disk, uptime (more than 7
  days: suggests restarting), the size of the temporary folder. Suggestions say what to say next: "fecha o X"
  (goes to the model's tools, asked as usual) or "limpa os temporários".
- "limpa os temporários": items in %TEMP% older than a day go to the Recycle Bin (those in use are skipped);
  says how much was freed. Saying it is the confirmation.
- Alerts, at most once a day each, as "Aviso" notices: a fixed disk over 90% full; memory over 90% for more
  than 5 minutes. Checked every minute by the daemon's tick; state in `health.json`.
- The model gets a `pc_health` tool too (report, clean_temp).
