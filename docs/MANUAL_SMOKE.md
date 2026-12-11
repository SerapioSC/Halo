# Manual smoke tests

The automated suite (`cargo test --workspace`) never touches the real PC, the network or a
human's eyes. The paths it cannot cover are `#[ignore]`d tests plus the checklist below, which
only a person at the machine can run. Nothing here spends Gemini quota unless it says so.

Run the scripted part from your own terminal (a normal PowerShell, not an MSIX-packaged
assistant shell — those see a virtualized `AppData`, and a Aureola launched from there writes to
the wrong place; see `AGENTS.md`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1   # lists everything, runs nothing
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -All -City 'Capivari de Baixo, SC'
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -Preview   # release build + preview window
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -Voice -TestWav .\teste.wav   # real key, spends quota
```

## What the script runs

| Switch | Test | Touches | Afterwards |
|---|---|---|---|
| `-Health` | `a_real_report` (`aureola-agent`) | reads CPU/memory/disks | nothing (read-only) |
| `-Weather -City …` | `real_weather` (`aureola-agent`) | Open-Meteo over the real network | nothing (temp state) |
| `-Media` | `media_now_for_real` (`aureola-tools`) | the media session | nothing (read-only) |
| `-Screenshots` | `a_real_screen` (+ `a_real_program` with `-ShotPid`, `a_real_window` with `-ShotHwnd`) | takes real pictures | the PNGs it wrote in `%TEMP%` are deleted by the script |
| `-Scheduler` | `a_real_task` (`aureola-app`) | creates and removes the real task `\Aureola\Lembrete-teste` (2030) | the script deletes the task again in a `finally`, even on failure |
| `-Preview` | `a_real_preview` (`aureola-app`) | builds the release, opens its preview window | pictures stay in the scratch dir (`-PreviewDir`, default `%TEMP%\aureola-preview-smoke`) |
| `-Voice` | `real_dictation`, `real_speech` (`aureola-app`) | the real Gemini with your key (**spends quota**) | the spoken `.wav` goes to `-SpeechOut` if given |

## The checklist a human runs (in Aureola's window)

Do these in a scratch instance when you can (`$env:AUREOLA_HOME = "$env:TEMP\aureola-dev"` before
starting a **debug** build), so nothing lands in the real data folder. Point that build at a
fake Gemini (`AUREOLA_DEV_GEMINI_URL`, see `README.md`) when a step needs the model; the real key
is never sent there.

1. **Reminder firing while Aureola is closed.** Create a reminder two minutes ahead, close Aureola's
   window, wait. Expected: Aureola opens by itself at the time (Task Scheduler task
   `\Aureola\Lembrete-…`), the reminder shows as its own conversation, it is said out loud (unless
   `voice.speak = "off"`), and the task is gone afterwards. If the PC was off, the next start
   says what was missed ("Enquanto eu estava fechado, você tinha: …").
2. **Attachments in the real window.** Drag a file onto the window, paste a picture with
   Ctrl+V (Win+Shift+S clipping), pick one with the paperclip, and take one with Ctrl+Alt+S
   ("olha minha tela") — the picture must be taken before Aureola comes to the front. Send a
   question with each. Expected: chips above the message box, the model answers about the
   picture, and pasted pictures land in `attachments\` in the data folder.
3. **A watch notice.** "Me avisa quando terminar o download", then download something small.
   Expected: an "Aviso" conversation, said out loud, the window flashes (and phones with
   notices on get the push). "O que você está vigiando?" lists it; a one-shot watch is gone
   after firing.
4. **The price condition.** "Me avisa quando o preço em <loja/página> baixar de R$ X" with X
   slightly above the current price, so the next check (every 30 min) fires. Expected: the
   page is re-read, Gemini says whether it happened (one request), and the notice arrives like
   any other. This one is slow by design — set it and wait.
5. **Voice, end to end.** Say "Aureola" (wake word) and an order in one go; dictate with Ctrl+M;
   let Aureola answer out loud. Expected: it listens after its name, answers spoken, then listens
   again for a few seconds ("e amanhã?"). The log line `wake: heard` says what it understood
   when it wakes (or not) wrongly.
6. **The phone, if handy.** Open the phone app, send a message, approve/deny a risky step from
   there, and check a notice arrives with the app closed.
7. **The mini-orb.** Click the small orb button in the title bar (next to the wake button):
   the window minimizes and just the orb floats, bottom-right the first time. Drag it somewhere
   else, then click it — the full window comes back with its size and place untouched. Turn it
   on again: it reappears where you left it. While it floats, ask Aureola something that needs an
   approval: the orb should turn amber, and clicking it opens the window on the card. Alt+Shift+Space
   brings the window back too. Close Aureola while mini and reopen: it starts mini again.

Tick the item off only when you have *seen* it work; "the test passed" is not the same thing
for items above.
