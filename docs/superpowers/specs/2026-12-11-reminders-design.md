# Reminders and scheduled tasks (design)

## Why

The user wants Aureola to act at a time without being asked again: "me lembra às 18h de ligar pro João",
"todo dia às 8h me dá um resumo do dia". Aureola is a normal window app that does not start with Windows, so
the reminder must also work when Aureola is closed: Windows' Task Scheduler opens Aureola at the time.

## Goals

- Create, list and cancel reminders by voice or text. Simple sentences are understood on the PC (no request);
  anything else goes to the model, which gets a `reminders` tool.
- Two kinds: **say** (Aureola says the text; no request) and **ask** (at the time, the text is sent to the model as
  a message, e.g. "me dá um resumo do dia"; one request).
- Repeats: once, every day, weekdays (Mon–Fri), one weekday ("toda segunda").
- At the time: the reminder shows in the chat as its own conversation (a client run labelled "Lembrete"), is
  said out loud (unless `voice.speak = "off"`), the window flashes when it is not in front, and phones with
  notices on get one.
- Aureola closed: a Windows scheduled task per reminder (folder `\Aureola\`) starts Aureola at its next time; it is
  removed when the reminder is done or cancelled, and rewritten after each repeat.
- PC off or Aureola closed past the time: on the next start, reminders more than 2 minutes late are said together:
  "Enquanto eu estava fechado, você tinha: …". Late repeats fire once, then move on to their next time.
- `Lembretes.md` in the vault mirrors the list (read-only for Aureola: it is rewritten on each change).

## Non-goals

- Snooze ("adia 10 minutos") as its own feature: the user says a new reminder.
- Dates far ahead with month names ("dia 3 de março") in the on-PC parser: the model handles them.
- Reminders on the phone when the PC is off.

## Anti-goals

- A scheduled task left behind for a reminder that no longer exists.
- A reminder said twice (task start + in-app timer) or never said because Aureola was busy.
- Registering tasks from test, preview or `target\` builds.

## Approaches

1. **Aureola keeps and fires reminders; Windows' Task Scheduler only wakes Aureola (picked).** Aureola stays a normal
   app; works closed; one place owns the list.
2. Windows toast notifications only: no voice, no chat, no model tasks.
3. Aureola always running hidden in the tray: against the rule that Aureola is a normal window app.

## The design

### Store (`aureola-agent::reminders`)

- `data_dir/reminders.json`: a list of `Reminder { id, text, kind: say|ask, repeat: once|daily|weekdays|
  weekly(0..6, Mon=0), hour, minute, next: i64 (unix secs) }`, written atomically.
- Local time from `aureola_core::time::local_offset_secs` and the civil-date helpers. `next_after(now)` gives the
  next firing at hour:minute local on an allowed day.
- `due(now) -> (on_time, missed)`: `next <= now`; missed when more than 120 s late. Firing a once reminder
  removes it; a repeat gets its next time after `now`.
- Every change rewrites `Lembretes.md` (vault root) when there is a vault, and calls the waker.

### Waker (Windows Task Scheduler)

- Trait `Waker { set(id, next_local: "YYYY-MM-DDTHH:MM:SS"), clear(id) }`, given to the agent through
  `AgentOptions`/`DaemonOptions` (`None` by default: tests, CLI, previews, builds outside the install folder).
- The app's waker runs `schtasks /Create /TN "Aureola\Lembrete-<id>" /XML <file> /F` (UTF-16 XML: one
  `TimeTrigger` at the local time, action = the installed `Aureola.exe`, `StartWhenAvailable`, battery limits off,
  `ExecutionTimeLimit PT0S`, `MultipleInstancesPolicy IgnoreNew`) and `schtasks /Delete … /F`, hidden.
- On start Aureola re-sets the tasks of all reminders, and deletes `Aureola\Lembrete-*` tasks with no reminder.
- Opening Aureola while it runs only brings the window back (single instance); the running Aureola fires on its own.

### Firing (in the agent, ticked by the daemon)

- The daemon ticks every 10 s with the current settings: `agent.fire_due(settings)`.
- say: a new conversation with `RunStarted { client: "Lembrete", model: "lembrete", text: "Lembrete: <text>" }`,
  answer "<Text>." (history: user line + answer, so the user can reply), `RunFinished`. No request.
- ask: `send_from(None, text, settings, client: "Lembrete")`: a normal model run in a new conversation,
  labelled. If the agent refuses (daily budget), it is logged and a say-style notice tells why.
- missed (on start): one say-style run listing them with their times.

### On-PC sentences (no request)

- Add: contains "me lembra"/"me lembre"/"me avisa"/"lembra-me" with a time: "às 18h", "às 18h30",
  "às 18:30", "18 horas", "meio-dia", "daqui a N minutos/horas", "em N minutos", "amanhã às 9h", "hoje às …";
  repeats "todo dia", "todos os dias", "de segunda a sexta", "dias úteis", "toda segunda" (… domingo).
  Text: what follows "de"/"que"/"pra" (the reminder) with the time phrase taken out. A time already past today
  (once, no "amanhã") means tomorrow. Answer: "Combinado, às 18:00 te lembro de ligar pro João."
- Ask (recurring only): a repeat phrase + time + an order without "lembra" ("todo dia às 8h me dá um resumo do
  dia"). Answer: "Combinado, todo dia às 08:00 eu faço: me dá um resumo do dia."
- List: "quais são meus lembretes", "meus lembretes", "lista os lembretes", "tenho algum lembrete".
- Cancel: "cancela/apaga/tira o lembrete de|do|da X": the reminder whose text has all of X's words; none or
  several: the model takes it.
- Anything that does not parse goes to the model.

### Model tool `reminders`

- `add {text, at: "YYYY-MM-DD HH:MM" local, repeat, weekday?, kind}`, `list`, `cancel {id}`. Write tier for add and
  cancel (no approval: it only schedules Aureola itself), Read for list. Outputs include `now_local`.

### Window, voice, phone

- A run with `client = "Lembrete"`: the window shows it (existing "another program" switch, only when the user
  is not mid-run), says the answer when it finishes (voice not "off"), flashes when not in front.
- Phone notices: a finished Lembrete run sends "Lembrete" + its answer to every phone with notices on.
- Chat label under such answers: none (the client line already says "Lembrete").

## Left to the builder

The exact phrase lists, the wording of answers, and the XML details beyond those above.
