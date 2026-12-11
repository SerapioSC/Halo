# Halo

A personal "Jarvis" for Windows 11, written in Rust and powered by Google Gemini.
Plan and roadmap: [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md).

**Halo is one app: `Halo.exe`.** It's an ordinary window, with a taskbar button, Alt+Tab, minimize, and a
close button that quits. Halo's brain runs inside the same process, so there's no background service, no
tray icon and no installer. The Gemini agent works your PC like a person would:

- files, with the Recycle Bin and undo
- PowerShell
- apps and windows, and reading what a window shows
- mouse and keyboard
- processes, power, volume, the music or video playing, and the clipboard
- **its own browser**, a panel inside its window (it never drives Chrome or Edge)

When it needs something only you can give, like signing in to a site, it asks with buttons to click
("Login feito" / "Ainda não") and carries on from your answer.

## Layout

| Path | What |
|---|---|
| `apps/halo` | `Halo.exe`: the window (egui, OpenGL orb shader) with the brain inside; `--headless` runs the brain alone |
| `apps/daemon` | `halo-daemon` library: Halo's brain. It holds the local gateway on `127.0.0.1`, the event bus, the agent, the single-instance lock and the logs |
| `apps/cli` | `halo-cli`: `chat`, `ask`, `key`, `cost`, `start`, `stop`, `ping`, `info`, `events`, `logs` |
| `crates/halo-core` | paths, the config store (TOML, atomic save, corrupt-file recovery), the Gemini key in Credential Manager, errors |
| `crates/halo-protocol` | JSON-RPC 2.0 messages, methods and events between the brain and its clients |
| `crates/halo-client` | async client for the gateway, used by the window and the CLI |
| `crates/halo-gemini` | Gemini REST client: SSE streaming, function calling, thought signatures, prices |
| `crates/halo-tools` | the tools (files, undo journal, PowerShell, desktop through UI Automation and `SendInput`, system) and the safety floor |
| `crates/halo-agent` | the agent loop: sessions, approvals, cancel, model fallback, step and cost limits, session log, cost ledger |
| `crates/halo-build` | build-script helper: the Windows manifest, icon and version info in each exe |

## Use it

Open **Halo** from the Desktop or the Start menu. Opening it again while it's open brings the window back.

**Only the orb, by voice.** At first Halo shows only its orb, big in the middle: say "Halo" (or touch the
orb) and talk. Halo answers out loud and listens again for what you say next. Under the orb, a caption:

- while you talk, your words as they are heard;
- while Halo works, the step it is taking ("Abrir youtube.com…"), each new one fading in;
- while it answers, its words as it says them: what has been said lights up, word by word, in step with
  the voice (it waits through the voice's pauses), a sentence or so at a time;
- otherwise what went wrong, or how to call it.

At the bottom, two buttons: the microphone (on, or mute: nothing is heard) and the chat. They fade while the
mouse is away and come back as it nears. The chat button, here or in the top bar, shows the conversation and
the message box (the switch fades from one to the other); the chat comes back by itself when Halo needs
something only it shows (a key, an approval, a question). Halo remembers which you left open.

In the chat, type and press Enter. The answer streams in as Halo writes it.

**Mini-orb.** The small orb button in the title bar (next to the wake button) puts the window aside minimized
and floats just the orb over your other windows, bottom-right at first. It shows the same states (breathing,
working, amber when Halo needs you, grey when the brain is off). Drag it where you want — Halo remembers the
spot — and click it (or press the hotkey, Alt+Space by default) and the full window comes back as it was.

**Instant commands.** Short everyday orders are done at once on the PC, without asking Gemini, so they spend
no request and no wait. Said or typed, with or without "Halo," and "por favor":

| Say | Halo |
|---|---|
| "volume 30", "coloca o volume em 50%", "aumenta o volume", "abaixa o volume", "muta", "volta o som" | sets the speaker volume |
| "pausa", "continua", "próxima", "volta a música", "que música é essa?" | the music or video playing, in any player (Spotify, YouTube in a browser, …) |
| "abre o YouTube" (also Google, Gmail, Netflix, Instagram, GitHub, ChatGPT, Twitch) | opens the site in Halo's browser |
| "abre o Spotify", "abre a calculadora" | opens the app |
| "bloqueia a tela", "desliga a tela" | locks the PC, or turns the screen off |

Only the whole sentence counts: "abre o Spotify e toca rock" goes to Gemini as usual, and so does an app that
would not open. The answer is a short ready sentence ("Volume em 30."), said out loud in orb mode, with
"Instantâneo, sem gastar cota" under it in the chat.

**Commands Halo learns.** When you ask the same sentence twice and Halo does it the same way both times, it
writes it down in `Comandos.md`, a note of your vault (Halo's data folder without a vault), and from then on does
it at once, without Gemini: "Comando gravado, sem gastar cota". Say **"grava esse comando"** to have the last
thing it did learned right away. Only steps that do not depend on what Halo saw are learned (opening an app or a
site, volume, music, keys, typing, windows, locking or turning off the screen); a click on a page is not. Each
command is a block you can read, edit or delete in Obsidian:

```
## modo jogo
- launch {"app":"League of Legends"}
- volume {"action":"set","level":40}
> Abri o LoL e deixei o volume em 40.
```

If a step fails (an app was renamed, say), Gemini takes the sentence as usual; when its new way works twice, it
replaces the old block. Approvals are asked as always.

**Reminders and scheduled tasks.** Say or type them; simple ones are understood on the PC, without Gemini:

| Say | Halo |
|---|---|
| "me lembra às 18h de ligar pro João", "me lembra de X às 18:30", "às 7 da noite" | today (tomorrow if that time has passed; "às 6" in the afternoon is 18:00) |
| "me lembra daqui a 20 minutos de tirar o bolo", "me avisa em 2 horas pra sair" | from now |
| "amanhã às 9h me lembra de pagar a conta" | tomorrow |
| "todo dia às 8h me lembra de tomar o remédio", "de segunda a sexta às 9h…", "toda segunda às 9h…" | repeats |
| "todo dia às 8h me dá um resumo do dia" | a task: at that time the sentence goes to Gemini (one request) |
| "quais são meus lembretes?", "cancela o lembrete do João" | lists, cancels |

Anything else ("me lembra dia 3 de março…") goes to Gemini, which has the `reminders` tool. At the time, the
reminder opens as its own conversation in the window ("Lembrete das 18:00"), is said out loud (unless
`voice.speak = "off"`), the window flashes, and phones with notices on get it. **Halo closed?** Each reminder is
also a task in Windows' Task Scheduler (folder `Halo`, `Lembrete-…`) that opens Halo at that time; Halo removes it
when the reminder is done or cancelled. If the PC was off, Halo tells you on its next start: "Enquanto eu estava
fechado, você tinha: …". The list is in `reminders.json` (Halo's data folder) and, to read, in `Lembretes.md` in
the vault.

**"Bom dia".** Once a day, the first time you use the PC from 5:00 on, Halo opens a "Bom dia" conversation and
says it: the date, the weather in your city (now, min/max, chance of rain, from Open-Meteo, no key), today's
reminders and what it is watching. No Gemini request. Tell it your city once: "minha cidade é Capivari de Baixo,
Santa Catarina". "Desliga o bom dia" / "liga o bom dia" turn it off and on (kept in `morning.json`).

**Watching things.** "Me avisa quando…", understood on the PC:

| Say | Halo tells you when |
|---|---|
| "me avisa quando terminar o download" | a new file in Downloads is whole (nothing still downloading) |
| "me avisa quando aparecer arquivo novo em Documentos\Notas" | a new file arrives there |
| "me avisa quando o Steam fechar" | that program (open now) closes |
| "me avisa quando o site exemplo.com.br mudar" | the page changes (read every 30 min, in Halo's browser) |
| "me avisa quando o preço em loja.com/tv baixar de R$ 300" | the page changes and Gemini, reading it, says whether it happened (1 request a change) |
| "o que você está vigiando?", "para de vigiar o download" | lists, stops |

"Sempre que…" keeps watching after it fires. Anything else goes to Gemini's `watch` tool. A notice is a conversation
"Aviso", said out loud, with the window flashing and phones told, like reminders. Kept in `watches.json`.

**Text snippets.** "Salva meu pix: 123.456.789-00", "salva como assinatura: Abraço, Anthonny" or "salva o que
eu copiei como endereço" keeps a text; "cola meu pix" (or just "meu pix") goes back to the window you were typing
in, pastes it and puts your clipboard back. "Quais são meus atalhos?", "muda meu endereço para …", "apaga o atalho
pix". They live in `Atalhos.md` in the vault, which you can edit. Passwords, codes and keys are refused. No Gemini.

**PC health.** "O PC está lento?" / "como está o PC?" says CPU and memory in use, the 5 heaviest programs, free
space per disk, how long the PC has been on and the size of the temporary files, with suggestions. "Limpa os
temporários" moves temporary files older than a day to the Recycle Bin. Once a day each, an "Aviso" when a disk is
over 90% full or memory has been over 90% for 5 minutes (`health.json`). Gemini can use it too (`pc_health`).

**Showing things to Halo.** Files go with your next message, as chips above the message box (each with an X):

- **drag** files onto the window;
- **paste** with Ctrl+V: files copied in Explorer, or a picture (a **Win+Shift+S** clipping, an image copied in a
  browser);
- the **paperclip** in the message box picks files;
- **Ctrl+Alt+S** ("olha minha tela") takes a picture of the screen under the mouse, *before* Halo comes to the front,
  and attaches it: then type or say your question.

Pictures (png, jpeg, webp) and PDFs go to the model as they are (up to 15 MB each, 10 files a message); text and
code files (up to 200 KB) go as their text; anything else (Word, Excel, zip…) goes as its path, and Halo opens it
with its tools if it needs to. Pasted pictures and screen pictures are saved in `attachments` in Halo's data folder
(removed after 30 days). A picture goes with its message and the next one, then becomes a line saying it was there.
By voice, "olha minha tela, que erro é esse?" makes Halo take a picture of the whole screen (the `screen` tool's
`whole_screen`), with its own window left out. Change or turn off the hotkey with `[hud] look_hotkey`
(`"off"` for none); Claude, ChatGPT and Gemini all see pictures and PDFs, DeepSeek doesn't.

The window has one bar at the top, Halo's own: the button that shows or hides your conversations, Halo's
name, the globe and new-conversation buttons, the browser's tabs, and minimize, maximize and close. Drag the bar to move the window, double-click it to
maximize, and drag any edge to resize it.

**Conversations.** Every conversation is kept, like in ChatGPT, in a list on the left, grouped by day ("Hoje",
"Ontem", "Últimos 7 dias", …), newest first.
- **New conversation:** the one you were in stays in the list.
- **Open one:** click it. Halo goes on from where it stopped, even after Halo was closed.
- **Delete one:** the bin on its line, then **Apagar?** to confirm.
- **Hide the list:** the button at the top left, or **Ctrl+Shift+S**. Halo remembers your choice.
- **Narrow window:** the list floats over the conversation instead of taking room from it.
- **Search old conversations:** the box at the top of the list: type words and press **Enter**; Halo shows every
  conversation where they were said (its title over the matching text), newest first, and a click opens it. Case
  and accents do not matter ("cafe" finds "café"). `halo-cli search <words>` does the same in the terminal.
  No model request is spent.

The message box is one slim row at the bottom: what you write, then the microphone and send (send turns into
stop while Halo works). A long text makes it grow. Behind the conversation, three soft lights drift slowly and
glow a little more while Halo works, listens or speaks.

**Halo's manner.** It talks like a friend in a chat: upbeat, short, with everyday Brazilian slang when you
use it, matching your tone. How it talks is also in the vault's `Perfil\Personalidade.md` (below): edit that
note and Halo follows it from the next message.

While Halo works, each step shows as a line in the conversation, like a log: an icon, what it did ("Leu a
página"), a detail (the site, the file, the text typed) and how long it took. The step in progress
shimmers. Once a request is done, a run of more than 3 steps folds into one line ("6 passos · 12 s");
click it to see them all.

When Halo clicks or types, its own cursor shows where: a small cyan comet with a fading trail. It flies
out from the orb (in the browser, in from the left), sends out a ring when it clicks, and while Halo
types it becomes a glowing caret that follows the text, with each letter rising from it as it's written.
This happens in Halo's browser and in the apps on your desktop.

The orb shows what Halo is doing:

- breathing when idle
- rings while it thinks
- ripples while it works
- amber when it needs your permission
- grey when the brain is off

| Key | Does |
|---|---|
| Enter | send |
| Shift+Enter | new line |
| Esc | deny a pending permission, quiet Halo while it speaks, otherwise clear the text |
| "Halo" (said) | listen, and send once you stop talking |
| Ctrl+Enter | allow a pending permission |
| Ctrl+M | dictate: start or stop listening |
| Ctrl+. | stop the running request |
| Ctrl+N | new conversation |
| Ctrl+Shift+S | show or hide the conversations |
| Ctrl+T / Ctrl+W | new browser tab / close the browser tab |
| Ctrl+L | the browser's address box |
| **Alt+Space** (anywhere) | bring Halo to the front, or minimize it if it's already in front |
| **Ctrl+Alt+Backspace** (anywhere) | emergency stop: everything Halo is doing stops |

**Changes to files.** When Halo writes or edits a file, its step shows how many lines came in and went
("+4 −1"). A click opens the lines themselves, in green and red. At the end of the answer, one card lists
every file changed ("Alterou 2 arquivos +21 −2"), each opening to its lines. The lines come from the steps
themselves, so this works for a reopened conversation too.

**Under each answer:** **Copiar** copies Halo's words, and **Pedir de novo** sends the same message again.
On an empty conversation, a few suggestions ("Organizar Downloads", "Criar um app", …) send themselves with a
click.

**Local pages.** Halo's browser opens pages on this PC by their path, as well as sites: a project's
`index.html` (or the project's folder), a PDF, an image. Typing such a path in the address box works the same
way. Programs and other files never open there.

**Motion.**
- The window opens with the orb growing out of a ripple of light.
- Messages, steps and answers rise into place as they come.
- Switching between the orb alone and the chat fades the new one in (the orb swells a little into place).
- The browser slides in from the right edge while the window grows to make room for it, and slides back out when you close it (the window gives the room back, unless you resized it meanwhile).
- While you dictate, the orb and the message box glow with your voice.
- With Windows' "Animation effects" off (Settings > Accessibility > Visual effects), all of this is skipped.

**Dictation.** The microphone button next to send (or **Ctrl+M**) lets you speak instead of typing. The
words appear in the message box as you speak, and you send them when you want.

- **Punctuation:** commas, periods and question marks come in as you pause.
- **The text keeps improving:** earlier words are corrected while you go on. Your slang stays as said ("mano",
  "tipo", "tá ligado", "bora").
- **Spoken edits work too:** "apaga a última frase".
- **Stopping:** click the button again or press Esc. Sending while it listens waits for the last words, then
  sends. Typing in the box stops the dictation, and what you typed stays.
- **How it works:** it uses Gemini's live transcription model (`gemini-3.5-transcribe-live`), free on the
  free tier, with the same key.
- **Privacy:** audio goes to Google only while the button is on, and nothing is heard before you press it. On
  the free tier Google may use that audio to improve its products.
- **If the microphone is refused:** turn on "Let desktop apps access your microphone" in Windows Settings,
  under Privacy & security > Microphone.

**Halo talks back.** When you spoke your message, Halo says its answer out loud, in Gemini's voice
(`gemini-3.8-flash-tts`, voice "Puck"), while the orb and the lights move with it. Markdown, tables, code and
links' addresses are left out of what is said. Esc, the microphone or a new message quiets it.
- If Gemini can't speak (no quota, no internet), Windows' own Portuguese voice (Maria) says it instead.
- `voice.speak = "always"` says every answer; `"off"` none.

**Call it by name, no clicks.** Say "Halo" (as it is said here, "Rêilo") and what you want, in one go or
after the little sound: "Halo, abre o YouTube". Halo listens, sends it once you stop talking, and answers
out loud. Then it keeps listening for about 6 seconds, so you can go on without the name ("e amanhã?").
Silence ends it.
- The name is heard on this PC, by Windows' own speech recognition. The microphone stays open while it
  waits (Windows shows the microphone in use), but nothing leaves the PC until the name is heard: then the
  words from the name on go to Gemini's transcription, like the microphone button.
- Saying the name while Halo speaks quiets it and listens.
- The button with the microphone and waves in the title bar turns it on and off; the choice is kept. Off,
  the microphone is closed.
- If Halo wakes up when nobody called it, or not when you do, the log says what it heard (`wake: heard`).

**Halo on your phone.** An app for the phone, served by Halo itself, with the same conversations as the
window: send messages (typed or spoken), watch Halo work, allow or deny its risky steps, answer its
questions, stop it, open older conversations, and hear the answers. It works from anywhere while the PC is
on with Halo open.
- It reaches the PC through Tailscale, a free private network of your own devices: install it on the PC and
  on the phone, with the same account. The phone button in the title bar shows what is missing (with
  links), then a QR code with the app's address (`https://<pc>.<tailnet>.ts.net/`). Halo sets up
  `tailscale serve` itself; the first time, Tailscale may ask you to turn HTTPS on for your network.
- On the phone, open the address, tap **Pedir acesso**, and click **Liberar** in Halo's window. To get an
  icon, use the browser's "Add to home screen" / "Install app".
- Only phones let in can use it (each keeps a secret of its own); the phone panel lists them, with
  **Remover**. The server itself only listens on the PC (port 47821); nothing reaches it but Tailscale.
- Voice on the phone uses the phone's own speech recognition and voice. "Falar as respostas" in its menu
  says every answer; a spoken message's answer is always said.
- **Avisos no celular** (in the app's menu) turns on notifications, even with the app closed: Halo
  answered a message sent from the phone, asks permission or a question during it, or could not finish.
  None come while the app is on screen, nor for messages sent on the PC. They go through the phone
  browser's push service (Google's, for Chrome), encrypted so only the phone can read them.

**The Android app** (`apps/android`): the phone app as an APK of its own (a Trusted Web Activity: it runs
in the phone's Chrome, full screen, with Halo's icon, splash and notices). Halo serves
`/.well-known/assetlinks.json` (from `apps/android/assetlinks.json`), which tells Chrome the app is Halo's.
To build it: JDK 17, the Android SDK (platform 35, build-tools 35) and Gradle 8.11; in
`apps/android/local.properties` put `sdk.dir`, `halo.host` (the address in the phone panel), `halo.keystore`
and `halo.keystore.password`; then `gradle assembleRelease`. A new signing key needs its SHA-256 in
`assetlinks.json`.

**Halo's hands on the phone.** The Android app also keeps a link to the PC in the background (a WebSocket
at `/api/link`, with a secret of its own: "Controle do celular" in the app lets it in, like the chat) and
gives the brain six tools: `phone_status`, `phone_notifications` (list, clear), `phone_files` (list, find,
copy, move, rename, mkdir, delete: deleting always asks), `phone_send_file` and `phone_get_file` (files go
straight between the PC and the phone, to Pictures/Halo or Download/Halo there and Downloads\Halo (celular)
here), and `phone_control` (flashlight, volume, silent mode, list and open apps, ring loud to find it,
lock the screen). Each power is allowed once in "Controle do celular"; on Xiaomi phones, battery "no
restrictions" and autostart keep the link alive. The phone cannot be turned off or on from here.

**Talking to Halo on the phone, and updating the app.** Talk from anywhere: the "Falar com o Halo"
quick-settings tile, holding the Halo icon, or (with "Chamar pela voz" on) saying "Halo, ..." while the screen
is on. `POST /api/ask` runs what was said on the PC and `POST /api/speech` says the answer in Gemini's voice
(the phone's own voice when that fails); the chat app uses the same voice. With "Controlar a tela" on,
`phone_screen` reads what is shown and taps, types, scrolls and swipes like a person; a "send" tap in a chat
app always asks first. `phone_control` also sets alarms and timers. Halo keeps the newest `Halo.apk` and
`Halo-android.json` next to `Halo.exe`; when they are newer than the phone's app, the chat menu shows
"Atualizar o app", which installs it and opens Halo again (Android asks once to let Halo install apps).
After a restart the link comes back by itself (if Tailscale starts by itself too); listening for "Halo"
comes back once the app is opened, since Android keeps the microphone from apps at boot.
**Memory (Obsidian).** Halo remembers your talks in an Obsidian vault, a folder of Markdown notes you can open
in Obsidian, read and edit. It is the vault Jarvis started (renamed **Halo Vault**), so Halo already knows
what Jarvis knew.
- **The diary:** every message and answer goes into `Conversas\YYYY-MM-DD.md`, with the tools used and whether
  you typed or spoke, in Jarvis' format.
- **Always known:** `Perfil\Chefe.md` (the main memory), `Perfil\Personalidade.md` and `Aprendizado\Lições.md`
  go with every message. Edit them in Obsidian and Halo knows at once.
- **Remembers by itself:** when you tell it something lasting (a preference, a person, a rule), Halo keeps it
  in `Memórias\<tema>.md` without asking ("Anotou na memória" in the steps).
- **Looks things up:** asked about the past ("lembra quando…", "quem é o Pablo?"), it searches the whole vault
  first ("Lembrou" in the steps) and answers from what it found.
- **Forgets on request:** "esquece que…" takes the lines out of the memories; they are listed in
  `Aprendizado\Correções.md`, not lost.
- **Where:** the vault named "Halo Vault" that Obsidian knows (Halo finds it, and fixes Obsidian's list when the
  folder was renamed, while Obsidian is closed). With none, Halo makes `Documents\Halo Vault` and adds it to
  Obsidian. Ask Halo "abre o cofre no Obsidian" to see it.

```toml
[voice]
language = "pt-BR"            # the language you speak; "" to detect it
mode = "smart"                # smart (punctuation, capitals, spoken edits) | verbatim (just the words)
vocabulary = ["Serapio"]      # your names and slang, so they come out right
speak = "spoken"              # say answers out loud: spoken (when you spoke) | always | off
speaker = "Puck"              # Gemini's voice (Kore, Sadachbia, Achird, …)
speech_model = "gemini-3.8-flash-tts"
wake = true                   # saying "Halo" starts listening (also the title bar's button)
follow_up = true              # after a spoken answer, listen a few seconds more

[memory]
vault = ""                    # the vault's folder; "" finds "Halo Vault" in Obsidian
diary = true                  # write every message and answer in Conversas\
```

When Halo starts, it reopens your last conversation if you used it in the last 8 hours. If it needs your
permission or an answer while the window is in the background, its taskbar button flashes.

**Halo's browser.** When Halo goes to a site, a panel opens on the right of its window with the page. A
narrow window grows to make room. The globe button at the top opens and closes the panel.

- It has tabs, like Chrome, in the bar at the top: each shows the site's icon and title. Click one to
  switch, × or a middle click to close, **+** for a new one. Halo can open several sites, each in its own
  tab. A cyan dot marks the tab Halo is using.
- The toolbar has back, forward, reload (stop while loading), and the address: type a site, or words to
  search. A "Halo" chip shows while Halo acts on the page.
- Closing the last tab closes the panel.
- You can use the page yourself. Signing in is always yours to do: Halo asks, you sign in in the panel, and
  you click **Login feito**.
- Sign-ins are kept between launches, in Halo's own browser profile.
- **Research.** Ask Halo to look something up on several sites at once ("compare X on three sites, with
  sources") and it sends up to 4 helpers. Each works in its own tab in the background (you see the tabs in
  the bar while they work; they close when done), only reads (no sign-ins, forms, buying or sending), and
  reports back with the addresses it used. Halo then writes the answer. The steps show which helper did what.
- **Downloads.** What you download yourself goes to your usual folder. What Halo downloads goes to
  `Downloads\Halo`, never over an existing file. Programs and scripts (`.exe`, `.msi`, `.bat`, `.ps1`,
  `.js`, macro documents and the like) are not downloaded when Halo starts the download: Halo tells you, and
  you can download it yourself in the panel if you trust it.
- **How Halo reads a page.** Every action (open, click, type, press, scroll, back) waits for the page to
  settle (it stops loading and its content stops changing, up to 5 s) and answers with the page as it is
  then, so one step does what used to take two. The page comes in reading order, what is on screen first;
  `find` looks through the whole page for some words and keeps only the matching parts. When the text is
  not enough (a chart, a photo, a layout), `browser_look` takes a picture of the page for Halo to see.
- The engine is WebView2, the Edge engine that comes with Windows 11. Halo starts it without any extra DLL.

**Code.** Tell Halo about a project folder ("abre o projeto C:\code\loja", "o build quebrou, conserta") and it
works like a developer:

- It opens the project: what kind it is (Rust, Node, .NET, Go, Python), its build, test and lint commands,
  the repo's instructions for agents (`AGENTS.md`, `CLAUDE.md`), the README, the docs and the git state.
  Halo remembers the projects you opened and notes you asked it to keep ("neste projeto use pnpm").
- To fix a failing build or test it runs the check, reads the errors (file and line), edits only the lines
  that need it, and runs the check again until it passes. Each edit shows as a small diff, and `desfaça`
  puts the file back.
- With git it looks freely (status, diff, log), and it may create or switch a branch and stage files. A
  **commit or a push always asks you first**, with the message. It never amends, resets or force-pushes.
- Asked for a spec or a design decision, it writes it in the repo (`docs/specs/NNN-name.md`,
  `docs/adr/NNN-name.md`) with the problem, the decision, the options set aside and how to test it.

**Other agents can use Halo.** `Halo.exe mcp` is an MCP server: an agent such as Claude Code can use Halo's
browser (with the sign-ins you made there) and the desktop tools. Everything it does shows in Halo's window,
under "Claude Code está usando o Halo", and the risky steps (closing or launching apps, sending messages)
wait for your OK there, even when Halo itself asks for nothing. Files and commands are not offered: the
other agent has its own. Halo must be open; the call says so if it isn't. To add Halo to Claude Code, for
every folder:

```powershell
claude mcp add --scope user halo -- "$env:LOCALAPPDATA\Programs\Halo\Halo.exe" mcp
```

Both hotkeys are set in the config. Set one to `"off"` to turn it off. If another app already uses the key
(PowerToys Run uses Alt+Space), the log says so; pick another key.

```toml
[hud]
hotkey = "Alt+Space"          # e.g. "Ctrl+Alt+H", "Win+Shift+Space", "F9", or "off"
```

## Halo fixing and improving itself

Ask Halo to fix a bug in itself or to add something to itself ("Halo, se corrige: ...", "Halo, adiciona ...
em você mesmo"). It opens its own source (the folder this Halo.exe was built from), reads its log, changes
the code with `edit_file` and runs `run_check` until the build, tests and lint pass.

**It looks before it applies.** For a change you would see, `upgrade_self preview` builds the new Halo and
opens it for a few seconds in a window of its own: a scratch home (`preview` in the data folder) with no
conversations, keys, vault, microphone, phone, hotkeys or shortcut. Halo looks at a picture of that window
and fixes the change until it looks right (`chat: true` shows the chat open; by default only the orb).
`upgrade_self status` lists the files changed since Halo opened, which is what an upgrade would put in.

Then `upgrade_self apply` (asks once):

1. **Integrity lock**: the files with Halo's safety rules, its tiers, its core instructions and the upgrade
   itself (`upgrade_self status` lists them) are built into Halo.exe; if they changed on disk, it refuses.
   Only you change them, by hand (then reinstall).
2. Runs every test, then the release build. Any failure: nothing changes, and Halo gets the errors to fix.
3. Keeps the running Halo as `Halo.rollback.exe`, puts the new `Halo.exe` in place and restarts.
4. The old Halo watches: if the new one closes or does not open within 90 s, it puts itself back and opens.
5. After the restart Halo says what changed and which files (or why it went back) in the window and on the
   phone. An upgrade with no file changed since Halo opened (or since the last upgrade) is refused: the
   change is not in the code yet, so Halo cannot claim it.
   History: `upgrades.jsonl` in the data folder. `upgrade_self rollback` goes back on request.

It needs Rust (`cargo`) on this PC, and a model with quota: one fix takes tens of model calls, so the free
Gemini tier (about 20 a day) only fits small fixes.

## Gemini
Halo needs a Gemini API key; the free tier works. Get one at <https://aistudio.google.com/apikey>, then
paste it into Halo when asked, or run `halo-cli key set`. It's stored in Windows Credential Manager
(`Halo/GeminiApiKey`), never in a file. `GEMINI_API_KEY` in the environment overrides it.

**Busy or out of quota → another model, at once.** Gemini's free tier is often overloaded (503) and each
model has its own small daily quota.

- When the model in use is busy or out of quota, Halo moves the request to the next model in the list right
  away, with no waiting.
- Halo stops trying a busy model for 30 minutes. A model that is out of quota stays out until its quota is
  back.
- Halo waits only when every model is unavailable:
  - a short busy spell, or a quota that returns within a minute: it waits;
  - otherwise it stops and says when the quota comes back.

```toml
[gemini]
model = "gemini-3.5-flash-lite"
fallback_models = ["gemini-3.6-flash", "gemini-3.1-flash-lite"]
thinking_level = "minimal"    # minimal | low | medium | high | xhigh (each model accepts some of these;
                              # Halo asks for `low` instead of `minimal` on models that reject it)

[agent]
max_steps = 60                # model calls per request
max_cost_per_run_usd = 0.50   # a request stops past this
max_cost_per_day_usd = 3.00   # no new request once today passes this
```

Halo estimates costs from Gemini's token counts and the paid-tier prices. On the free tier you pay nothing.
The line under the message box shows the model answering and today's estimate.

**Fewer requests, smaller ones.** The free tier counts requests, and every request carries the whole
conversation, so Halo spends both with care:

- Browser actions answer with the page once it settles, so the model does not need a second call to read it.
- Older tool results are shortened in what is sent (the newest three steps go whole; `research` and
  `ask_user` answers always go whole). The cut moves four steps at a time, so the start of each request stays
  the same and Gemini's cache keeps working. The session log keeps everything.
- Pictures (`browser_look`, `screen` with `look`) go with the last two steps only; the log keeps none.
- The same call that gave the same result twice in a row is not run a third time: the model is told to try
  another way.
- Pictures reach Claude and OpenAI as images too; DeepSeek, which has no eyes, is told a picture was taken.

## Other AI keys: Claude, OpenAI, DeepSeek
Halo can also think with Claude (Anthropic), OpenAI or DeepSeek. Open **Chaves e limites** at the bottom
of the side and paste an API key; Halo works out whose key it is:

- `sk-ant-…` is Anthropic's (checked against its API); admin keys are refused;
- `AIza…` is Gemini's;
- other `sk-…` keys: DeepSeek if its balance API accepts the key, OpenAI otherwise.

Each key starts with a model, which you can change: Claude starts on `claude-opus-5-5`, DeepSeek on
`deepseek-chat`, and OpenAI on its newest plain `gpt-…` model. The keys are kept in Credential Manager
(`Halo/Key/…`), and the list, the budgets and what was spent in `keys.json` in Halo's data folder.

**One runs out → the next one answers, by itself.** Halo tries Gemini's models first, then each key in
the panel's order (**Subir** moves one up). A key is set aside when:

- its credit or spending limit runs out (HTTP 402, or `enforced_spend_limit_reached`,
  `insufficient_quota` or `insufficient_balance`): for 6 hours;
- it is refused (401/403): until Halo restarts.

Rate limits and busy spells work as with Gemini. The conversation carries over between providers, and
Claude's thinking goes back to Claude unchanged. Claude requests include Anthropic's server-side
fallbacks (`fallbacks: "default"`): when Claude declines a request for safety reasons, Anthropic retries
it on a fallback model.

**How much is left.** The side shows a bar per brain:

- Gemini: the free requests left today (counted by Halo per model: 500 a day for each Flash-Lite, 20 for the
  Flash models — Google's real refusal is what pauses a model, the bar just shows the count);
- DeepSeek: the balance its API reports, against the highest balance Halo has seen;
- Claude and OpenAI: what is left of the monthly budget you set for the key (US$ 10 to start), from the
  token counts and prices. No API key can read an account's credit, or a Claude Code or ChatGPT
  plan's usage. OpenAI has no prices in Halo yet, so its bar shows tokens instead.

The rate-limit headers (tokens left this minute) show in the bar's tooltip. A key that is set aside shows
0 % and why. `agent.max_cost_per_run_usd` and `agent.max_cost_per_day_usd` count every provider: raise
them before long jobs on Claude.

## What Halo can do, and safety

| Area | Tools |
|---|---|
| Files | `list_dir`, `find_files`, `read_file`, `search_text`, `write_file`, `make_dir`, `copy_path`, `move_path`, `delete_path`, `undo` |
| Commands | `run_shell` (Windows PowerShell 5.1) |
| Code | `project` (open, list, note, forget), `edit_file` (replace exact text, shows a diff), `run_check` (build, test or lint, with the errors by file and line), `git` (status, diff, log, show, branches, create or switch a branch, stage, commit, push) |
| Desktop | `launch`, `list_windows`, `window`, `screen` (reads a window's controls; with `look`, also a picture of it, with how to click a point seen in it), `click`, `type_text`, `press_keys`, `set_value` |
| System | `processes`, `power` (also turns the screen off), `volume`, `media` (play, pause, skip, what is playing), `clipboard` |
| Browser (in Halo's window) | `browser_open`, `browser_read` (the page's text and numbered elements: what is on screen and just below; `find` searches the whole page, `whole` reads all of it), `browser_look` (a picture of the page), `browser_click`, `browser_type`, `browser_press`, `browser_scroll`, `browser_back` (each action answers with the page once it has settled), `browser_tabs` (list, switch, close), `research` (up to 4 helpers, each reading in its own background tab) |
| You | `ask_user` (a question with buttons) |

By default Halo acts without asking. These rules hold whatever the setting:

- **Deleting means the Recycle Bin.**
  - `delete_path` never deletes for good, and it refuses drives that have no Recycle Bin.
  - Every file change goes into an undo journal. Ask "desfaça" (or call `undo`) to put things back, newest
    first.
- **Messages ask first.** Before pressing Enter or Send in a chat or mail app, Halo waits for your OK. This
  covers WhatsApp, Discord, Telegram, Slack, Teams, Outlook, Gmail in a browser, and similar apps. It also
  covers the same sites in Halo's own browser.
- **Commits and pushes ask first**, showing the message; git history is never rewritten.
- **Passwords are yours.** Halo never types into a password field, and it never asks you for a password or a
  code sent by SMS or e-mail. You type those in the panel yourself.
- **No programs from the web.** Halo never downloads a program or script on its own (see Downloads above).
- **Some things are refused**, and Halo tells you to do them yourself:
  - wiping or formatting disks
  - changing boot settings
  - deleting restore points
  - turning off Defender or the firewall
  - changing Windows' or Program Files' folders
  - ending Windows' core processes
- **Emergency stop**: **Ctrl+Alt+Backspace** stops everything Halo is doing.

```toml
[safety]
ask = "never"                 # never | risky (also asks before commands, deletes, closing apps, power) | always
stop_hotkey = "Ctrl+Alt+Backspace"
```

Halo uses the mouse and keyboard like you do. While it works on the desktop, leave them alone, or press the
stop hotkey to take over.

## Where Halo lives, and updating it

`Halo.exe` is in `%LOCALAPPDATA%\Programs\Halo\`. The Desktop and Start-menu shortcuts point there. Halo
keeps its Start-menu shortcut up to date on its own.

To update Halo while it's open:

1. Build it.
2. Rename the running `Halo.exe` aside, because Windows doesn't overwrite a running program.
3. Copy in the new one.

```powershell
cargo build --release -p halo-app
$dir = "$env:LOCALAPPDATA\Programs\Halo"
if (Test-Path "$dir\Halo.exe") { Move-Item "$dir\Halo.exe" "$dir\Halo.old-$(Get-Date -Format yyyyMMddHHmmss).exe" }
Copy-Item target\release\Halo.exe "$dir\Halo.exe"
```

Halo notices the new file within a few seconds and shows **Atualizar** at the top. Click it, and Halo
restarts into the new version with the conversation still there. The renamed old copy is deleted on the
next start.

## Requirements

- Rust stable. Either toolchain works:
  - **GNU** (`stable-x86_64-pc-windows-gnu` + MinGW-w64 on `PATH`), used on the dev machine;
  - **MSVC** (`stable-x86_64-pc-windows-msvc` + Visual Studio Build Tools "Desktop development with C++"),
    used in CI. MSVC builds embed the manifest only, not the icon.

## Run from source

```powershell
cargo build --workspace
.\target\debug\Halo.exe                 # the app (with a console for logs in debug builds)
.\target\debug\halo-cli.exe chat        # connects to the open Halo, or starts it without a window
.\target\debug\halo-cli.exe events      # watch events live
.\target\debug\halo-cli.exe logs -f
.\target\debug\halo-cli.exe stop        # stops Halo (the window closes too)
```

**Without spending tokens.** Point a debug build at a fake Gemini, meaning any local server that speaks
`streamGenerateContent` SSE. Set `$env:HALO_DEV_GEMINI_URL = "http://localhost:18777"` before starting it.
Release builds ignore this variable, and the real key is never sent there.

**A separate, throwaway instance.** Set `HALO_HOME` to give Halo its own config, logs, gateway and window:

```powershell
$env:HALO_HOME = "$env:TEMP\halo-dev"; .\target\debug\Halo.exe
```

## Test

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Where things live

| What | Where |
|---|---|
| The app | `%LOCALAPPDATA%\Programs\Halo\Halo.exe` |
| Config | `%APPDATA%\Halo\config.toml` |
| Logs (daily, 14 days kept) | `%LOCALAPPDATA%\Halo\logs\` |
| Gateway address + token (while running) | `%LOCALAPPDATA%\Halo\run\gateway.json` |
| Conversations as the window shows them (the list on the left) | `%LOCALAPPDATA%\Halo\conversations\` |
| The brain's log of each conversation (messages, tool calls, approvals, costs) | `%LOCALAPPDATA%\Halo\sessions\` |
| Daily cost totals (`halo-cli cost`; the window no longer shows them) | `%LOCALAPPDATA%\Halo\costs.json` |
| Window position and size | `%LOCALAPPDATA%\Halo\window.json` |
| Phones let in (name, secret, where their notices go) | `%LOCALAPPDATA%\Halo\phones.json` |
| Halo's key for signing notices | `%LOCALAPPDATA%\Halo\push-key.txt` |
| Halo's memory: the diary, what it keeps, your profile | the Obsidian vault, `Área de Trabalho\Agent AI\Halo Vault` |
| Halo's browser profile (cookies, sign-ins) | `%LOCALAPPDATA%\Halo\browser\` |
| What Halo downloads | `Downloads\Halo\` |
| Undo journal (file changes) and the copies it keeps | `%LOCALAPPDATA%\Halo\journal.jsonl`, `%LOCALAPPDATA%\Halo\undo\` |
| Gemini API key | Windows Credential Manager, `Halo/GeminiApiKey` |

`HALO_LOG=debug` raises the log level without touching the config.
