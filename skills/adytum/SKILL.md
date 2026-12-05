---
name: adytum
description: Work in an Adytum cell, a sealed VM on this machine, as an agent beside its owner. Use when a task runs a browser or desktop in an adytum-* cell, signs in to a site in one, drives its screen (adytum screen, adytum mcp), moves files in or out, uses the cell's clipboard, or hands the screen to the owner with adytum view. Also when an adytum command fails.
---

# Working in an Adytum cell

The owner's own guide is `docs/operating.md` in the Adytum repository; this is the short form.

## Before anything

1. `adytum doctor`. If `on-path` warns or `adytum` is missing, run `sh scripts/install.sh` in the Adytum checkout. Never build a private copy elsewhere.
2. `adytum ls` to see the cells. One cell per identity, behind a wall named for it.

## Never

- Delete, recreate or clone a signed-in cell to get past an error. Read the error's fix; if it does not settle it, stop and ask.
- Read, type, paste or store a password, a one-time code or a view's password. Never run `adytum view` without `--open` (it prints the password).
- Send input while the owner views the screen, unless they asked to work together (`shared`).

## Browser mode

- Site allows automation: `CELL=<cell> WALL=<wall> MODE=automation sh docs/recipes/firefox.sh`, then Mozilla's MCP server over `adytum exec` (see `docs/recipes/firefox.md`).
- Site refuses it (Meta, Google sign-ins and the like): `MODE=plain`, then drive the screen. Hiding automation from a site is allowed when the work needs it.
- A plain Firefox's first start shows Mozilla's terms of use: never click Continue yourself, hand over to the owner.

## Driving the screen

Prefer the MCP server `adytum mcp <cell>` (command `adytum`, arguments `mcp <cell>`). Otherwise `adytum screen <cell> shot|click|move|drag|scroll|key|type|wait|status`.

- Every action returns a screenshot: check it before the next one. Coordinates are pixels on the 1280x800 screen.
- Click a field before typing. Go to a page with `key ctrl+l`, `type <url>`, `key Return`, then `wait`.
- `type` and `clipboard set` take text on stdin. Use the clipboard (`clipboard_set`, then `ctrl+v`) for long plain text, never for secrets.
- `screen_in_use` means the owner is viewing: wait.
- "no screen tools yet": run `adytum screen <cell> setup` once.

## Handing over

For a sign-in, password, code, CAPTCHA, payment or the owner's choice:

1. Tell the owner in one or two lines what to do.
2. Call the MCP tool `handoff` (or ask them to run `adytum view <cell> --open`). Screen Sharing opens on their Mac with the password on their clipboard.
3. Wait. `handoff` returns when they close the view; check its screenshot.

A secret the owner needs to paste goes in from their own terminal: `pbpaste | adytum clipboard <cell> set`.

## Files

- In: `adytum cp ./file <cell>:` or `put_file` puts it in `~/Inbox`; in a file dialog press `ctrl+l` and type `~/Inbox/<name>`.
- Out: downloads land in `~/Downloads`; `adytum cp <cell>:Downloads/<name> .` or `list_downloads` and `get_file`.

## Long-running programs

`adytum exec` waits until every process holding its output ends. Start anything that keeps running with `adytum exec --detach <cell> -- <command>`.

## Errors

- `ledger_newer`: install the current build (`sh scripts/install.sh`), run again. Nothing is broken.
- `ledger_unreadable`: stop and ask the owner. Delete nothing.
- Anything else: follow the fix the error prints.

When done, `adytum stop <cell>`: the profile keeps its sign-ins.
