# Operating a cell

How a person and an agent work in a desktop cell together: install, one cell per identity, the two browser modes, driving the screen, handing it over, secrets, files, and what to do when something fails. The [README](../README.md) lists the commands; [the design](design.md) says why they work as they do. [`skills/adytum/SKILL.md`](../skills/adytum/SKILL.md) is the same guidance as a Claude Code skill.

## Install first

```text
sh scripts/install.sh
adytum doctor
```

Run both before work, and after pulling a new Adytum. `install.sh` builds with the Rust that `rust-toolchain.toml` pins, whatever `cargo` is first on PATH, and installs `~/.local/bin/adytum`. `adytum doctor` names the build (`build`) and warns when the `adytum` on PATH is another one (`on-path`). Every agent on the machine uses that one install: building a private copy somewhere else is how a ledger ends up written by a newer build than the one reading it.

## One cell per identity

Each identity (an account, a person, a project) gets its own desktop cell behind its own wall, named for it:

```text
CELL=adytum-shop-ff WALL=wall_shop MODE=plain sh docs/recipes/firefox.sh
```

A cell's profile keeps its sign-ins across `adytum stop` and `adytum start`. Stop a cell when the work is done.

Never delete, recreate or clone a signed-in cell to get past an error. Its sign-ins are in its disk and are not coming back. Read the error's fix; if it does not say what to do, stop and ask the owner.

## Pick the browser mode

- `MODE=automation` for sites that allow an automated browser. Drive it with Mozilla's MCP server over `adytum exec`; see [the Firefox recipe](recipes/firefox.md).
- `MODE=plain` for sites that refuse one, such as some sign-ins. Drive it at the screen with `adytum mcp` or `adytum screen`.

Run the recipe again with the other mode to switch: the profile carries over. On its first start a plain Firefox shows Mozilla's terms of use; accepting them is the owner's, so hand the screen over for it.

## Drive the screen

Add the cell's MCP server to the agent's client: the command is `adytum`, the arguments `mcp <cell>`. Every action answers with a screenshot. Without MCP, the same actions are `adytum screen <cell> ...`.

- Look before each step. Coordinates are pixels on the 1280x800 screenshot, from its top left.
- Click a field before typing into it; the window manager gives the keyboard to what was clicked.
- `ctrl+l`, then the address, then `Return` goes to a page. `wait` waits until the screen stops changing, such as after a page loads.
- For long plain text, `clipboard_set` and then `ctrl+v` is faster than typing. Never for a secret.

## Hand the screen to the owner

Sign-ins, passwords, one-time codes, CAPTCHAs, payments and choices that are the owner's go to the owner:

1. Say in the chat what to do, in one or two lines.
2. Call `handoff` (or tell them to run `adytum view <cell> --open`). It opens the screen in their Mac's Screen Sharing and puts the view's password on their clipboard to paste.
3. Send no input. While they are connected, input is refused with `screen_in_use` anyway, unless `shared` is passed; pass it only when they ask to work alongside.
4. `handoff` returns when they close the view, with a screenshot. Check it before going on.

## Secrets

An agent never reads, types or pastes a password, a code or a view's password, and never puts one in a file or an argument. The owner pastes a secret from their own terminal, after clicking the field in the view:

```text
pbpaste | adytum clipboard <cell> set
```

It serves the text for 3 pastes or 60 seconds, then empties the clipboard; `adytum clipboard <cell> clear` empties it at once. macOS Screen Sharing does not share the Mac's clipboard with the cell's screen share, so this is the way in.

## Files

- In: `adytum cp ./file <cell>:` (or the MCP tool `put_file`) puts it in `~/Inbox`. In a site's file dialog, press `ctrl+l` and type `~/Inbox/<name>`.
- Out: the browser saves downloads to `~/Downloads`. `adytum cp <cell>:Downloads/<name> .` (or `list_downloads` and `get_file`) brings one out.

## Programs that keep running

`adytum exec` returns when every process that holds its output has ended, so a program that stays up, or forks one that does, holds it. Start such a program with `adytum exec --detach <cell> -- <command>`: it runs as a systemd unit of its own, and the command prints the unit's name and how to read its log.

## When something fails

Every error ends with a fix. Follow it. Some that agents meet:

- `ledger_newer`: a newer Adytum wrote the ledger. Run `sh scripts/install.sh` in an up-to-date checkout, then the command again. The cells are fine.
- `ledger_unreadable`: stop and ask the owner. Do not delete or move anything.
- `screen_in_use`: the owner is viewing the screen. Wait for them.
- A screen command that says the desktop has no screen tools: run `adytum screen <cell> setup` once. It adds the window manager, the tools, `~/Inbox` and `~/Downloads` to a cell made before they were part of the desktop.

## Starting over

Starting over throws away every cell and everything in it, sign-ins included, so only the owner decides it. Adytum keeps its ledger at `~/.adytum/adytum.sqlite` (or under `ADYTUM_HOME`) and its VMs in `~/.adytum/lima`. To start over, the owner deletes each cell with `LIMA_HOME=~/.adytum/lima limactl delete --force <name>` for each `adytum-*` name `limactl list` shows there, moves `adytum.sqlite` out of the folder, and runs any `adytum` command, which makes a new ledger.
