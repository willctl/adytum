---
name: adytum
description: Work in an Adytum cell, a sealed VM on this machine, as an agent beside its owner. Use when a task runs a browser or desktop in an adytum-* cell, signs in to a site in one, drives its browser or screen (adytum browser, adytum screen, adytum mcp), moves files in or out, uses the cell's clipboard, or hands the screen to the owner with adytum view. Also when an adytum command fails.
---

# Working in an Adytum cell

The owner's own guide is `docs/operating.md` in the Adytum repository; this is the short form.

## Before anything

1. `adytum doctor`. If `on-path` warns or `adytum` is missing, run `sh scripts/install.sh` in the Adytum checkout. Never build a private copy elsewhere.
2. Before a cell runs anything untrusted, `adytum verify <cell>`: exit 1 means a check of its wall failed or could not be made. Tell the owner which; do not work around it.
3. `adytum ls` to see the cells. One cell per identity, behind a wall named for it.

## Never

- Delete, recreate or clone a signed-in cell to get past an error. Read the error's fix; if it does not settle it, stop and ask.
- Read, type, paste or store a password, a one-time code or a view's password. Never run `adytum view` without `--open` (it prints the password).
- Send input while the owner views the screen, unless they asked to work together (`shared`).

## The browser

- Set up or update: `CELL=<cell> WALL=<wall> sh docs/recipes/firefox.sh`. Firefox runs as a normal browser, with no remote control port, and the Adytum hand (an extension) force-installed. Never start Firefox with Marionette or a remote debugging port.
- `browser_snapshot` first: each element gets a ref such as `e12`. Then `browser_click`, `browser_hover`, `browser_type` (at the screen, as a person), `browser_fill`, `browser_select`, `browser_eval` (extension world by default, `world: page` for the page's own), `browser_open`, `browser_screenshot`, `browser_wait`. New snapshot after the page changes.
- Without MCP: `adytum browser <cell> <action> '{json}'`, or the JSON on stdin.
- `no_browser`: Firefox with the hand is not running; it starts with the cell, so wait a few seconds, then run the recipe again.

## Driving the screen

Prefer the MCP server `adytum mcp <cell>` (command `adytum`, arguments `mcp <cell>`). Otherwise `adytum screen <cell> shot|click|move|drag|scroll|key|type|wait|status`. In a page, prefer the browser tools above; the screen is for what is outside a page.

- Every action returns a screenshot: check it before the next one. Coordinates are pixels on the 1280x800 screen.
- Click a field before typing. Go to a page with `key ctrl+l`, `type <url>`, `key Return`, then `wait`.
- `type` and `clipboard set` take text on stdin. Use the clipboard (`clipboard_set`, then `ctrl+v`) for long plain text, never for secrets.
- `screen_in_use` means the owner is viewing: wait.
- "no screen tools yet": run `adytum screen <cell> setup` once.

## Handing over

For a sign-in, password, code, CAPTCHA, payment or the owner's choice:

1. Tell the owner in one or two lines what to do.
2. Call the MCP tool `handoff` (or ask them to run `adytum view <cell> --open`). Screen Sharing opens on their Mac, signed in; Command-C and Command-V work in it.
3. Wait. `handoff` returns when they close the view; check its screenshot.

A secret the owner needs to paste: they copy it on their Mac and press Command-V in the view. `adytum app <cell> --label "<name>"` makes them an app that opens the view.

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
