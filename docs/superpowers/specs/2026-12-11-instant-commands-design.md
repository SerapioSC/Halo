# Instant commands (short design)

## Why

The free Gemini tier gives about 20 requests a day, and each one takes seconds. Short, everyday orders
("volume 30", "pausa", "abre o Spotify") should not spend any of that: Aureola does them at once, on the PC.

## Goals, non-goals, anti-goals

- Goals: a fixed set of short Portuguese phrases done without the model, answered with a short ready
  sentence (said out loud in orb mode, like any answer), shown as a normal step; the same for the window,
  the phone and the CLI (it lives in the brain).
- Non-goals: understanding free-form sentences; other languages; macros (they come with routines).
- Anti-goal: doing the wrong thing. A sentence with anything more ("abre o Spotify e toca rock") goes to
  the model as today. Missing a command is fine; misfiring is not.

## Approaches

1. **Phrase rules on the PC, in the brain (picked).** Free and instant; strict whole-sentence matching.
2. A small model call to classify the sentence: costs a request and seconds, which is what this removes.
3. Matching in the window only: the phone and the CLI would not get it.

## The design

- `aureola-agent::instant`: `parse(text) -> Option<Command>`, after taking off the name ("Aureola,"), politeness
  ("por favor") and punctuation, accents ignored. Commands and their tool calls:
  - volume: "volume 30" / "volume em 30%" (set), "aumenta o volume" (up), "abaixa o volume" (down),
    "muta" / "silencia" (mute), "desmuta" / "volta o som" (unmute) → `volume`;
  - music: "pausa", "continua" / "play", "próxima" / "pula", "anterior" / "volta a música",
    "que música é essa" → new tool `media` (Windows' media session: any player);
  - "abre <app>" (one to three words, no "e") → a known site in Aureola's browser (`browser_open`), else
    `launch`; if opening fails, the sentence goes to the model as usual;
  - "bloqueia a tela" → `power lock`; "desliga a tela" → new `power screen_off`.
- The run: `RunStarted` with model "instantâneo"; the call goes through `call_tools` (same events, tiers
  and approvals as any step); the answer is a ready sentence sent as the run's text; the history gets the
  user's text and that answer as plain text (no function call parts, which Gemini 3 would want signed).
  No request is counted.
- Left to the builder: the exact phrase list and the ready sentences.
