# File-manager integration

These hooks only **open a preview**. Every one runs `metaclean-preview`,
which opens a terminal with `metaclean inspect -- FILES…`: each file's
metadata by category, embedded thumbnails/previews, and what the default
policy would remove or keep. Nothing is cleaned or written on click; the
script never runs `scrub`.

| file | install to |
|---|---|
| `metaclean-preview` | `~/.local/bin/` (must be executable and on `PATH`) |
| Nautilus / Files | `ln -s ~/.local/bin/metaclean-preview ~/.local/share/nautilus/scripts/"metaclean inspect"` (right-click → Scripts) |
| `metaclean-preview-dolphin.desktop` | `~/.local/share/kio/servicemenus/` (KDE 6; make it executable) |
| `metaclean-preview.desktop` | `~/.local/share/applications/` (appears under "Open With…") |

Set `METACLEAN=/path/to/metaclean` if the binary is not on `PATH`.

A GUI should call `metaclean --json inspect FILES…` itself, show the result,
and only run `metaclean --json scrub …` after the user chose a policy and
output location (see `docs/json.md`).
