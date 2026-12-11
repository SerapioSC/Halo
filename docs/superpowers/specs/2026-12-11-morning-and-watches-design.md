# "Bom dia" and watching things (design)

Approved by the user on 2026-12-11 (they picked ideas 3 and 4 and gave their city).

## "Bom dia"

- Once a day, the first time the user is at the PC (input in the last 2 minutes) from 5:00 on, Aureola opens a
  conversation "Bom dia" (or "Boa tarde"/"Boa noite" by the hour) and says it: the date, the weather in the
  user's city (now, min/max, chance of rain), today's reminders, and what Aureola is watching.
- Built on the PC: no model request. Weather from Open-Meteo (no key): the city is geocoded once
  (`geocoding-api.open-meteo.com`, matching the state and country the user named) and cached.
- State in `morning.json` (data folder): on/off, city, coordinates, the last day it was said.
- On-PC phrases: "minha cidade é …", "desliga o bom dia", "liga o bom dia", "bom dia" asked by the user is just a
  message (no special case). Without a city, the brief says how to set one.

## Watching

- Kinds: a download finishing (Downloads: no partial files left and sizes still), new files in a folder, a
  program closing, a site changing (optionally with a condition, e.g. a price).
- On-PC phrases: "me avisa quando terminar o download", "me avisa quando aparecer arquivo novo em Documentos",
  "me avisa quando o Steam fechar", "me avisa quando o site x.com mudar", "sempre que …" (keeps watching),
  "o que você está vigiando?", "para de vigiar …". Anything else goes to the model's `watch` tool.
- Checked by the daemon tick (10 s); sites every 30 min, read in Aureola's own hidden browser (a helper's tab) when
  there is one, else downloaded directly. A site's first reading is the baseline.
- When it happens: a "Aviso" conversation, said out loud, the window flashes, phones get it. A site with a
  condition sends the change to the model (one request per change) to judge it.
- A watch ends when it fires, unless it repeats. State in `watches.json`.

## Shared

`Agent::announce` takes a label; runs labelled "Lembrete", "Bom dia" or "Aviso" are notices (`is_notice`): said
out loud, the window flashes, phones are told.
