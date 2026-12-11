# Showing things to Aureola (design)

## Why

The user wants to show Aureola what they are looking at: a photo, a PDF, an error on screen, a file. Today the
chat sends text only and Aureola's screenshots take one window, never the whole screen.

## Goals

- Attach files to a message: drag them onto the window, paste them (Ctrl+V: copied files or a copied image,
  e.g. from Win+Shift+S), or pick them with a paperclip button. Chips above the message box, each with an X.
- What goes to the model: images (png, jpeg, webp) and PDFs as inline data; text and code files (up to 200 KB)
  as text; anything else (or too big: over 20 MB) as its path, for Aureola's own tools.
- The user's bubble lists the attached files.
- Hotkey "olha minha tela" (`hud.look_hotkey`, Ctrl+Alt+S by default): a picture of the whole monitor under
  the mouse, taken before Aureola comes forward, attached to the message box, which gets the focus.
- By voice ("olha minha tela, que erro é esse?"): the `screen` tool's `look` without a window shows the whole
  monitor; Aureola's own windows are left out of every such picture (Windows' display affinity, set only
  for the instant of the shot).
- Claude and OpenAI get attachments in their own formats (image blocks, PDF documents / files); DeepSeek gets a
  note that it cannot see them.

## Non-goals

Attachments from the phone; audio and video; region selection of Aureola's own (Win+Shift+S covers it).

## Anti-goals

Aureola in its own screen pictures; a pasted image lost when Aureola restarts before sending (it is saved first);
a message with attachments taken by an on-PC shortcut (instant, learned, reminder): it always goes to the model.

## Approaches

1. **Attachments as paths through the gateway, read by the brain (picked):** the brain already runs on the
   same PC; small protocol change; the session log stays light (pictures are not logged).
2. Send file bytes through the gateway: heavy JSON for nothing, since both sides share the disk.
3. Let the model open files with `read_file` only: cannot see images or PDFs.

## The design

- Protocol: `SendParams.attachments: Vec<String>` (paths) and `RunStarted.files: Vec<String>` (names), both
  serde-default.
- `aureola-agent::attach::parts(paths) -> Vec<Part>`: one part per file as above, plus a line naming each.
  `Agent::send_with(session, text, files, settings)`; `run` skips the at-once paths when there are files.
- Pasted or hotkey pictures are saved as PNG in `data_dir/attachments/`.
- `aureola-tools::desktop`: `monitor_shot(point) -> Shot` (the monitor under a point, Aureola hidden from it),
  `clipboard_files()`, `clipboard_png()`; `screen look` without `window` = the whole monitor under the mouse.
- App: drop (egui `dropped_files`), Ctrl+V (clipboard files/image before egui's text paste), the paperclip
  (Windows' open-file dialog), chips, the hotkey thread gets a third key.
