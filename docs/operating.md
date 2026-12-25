# Operating a cell

How a person and an agent work in a desktop cell together: install, one cell per identity, the browser, driving the screen, handing it over, secrets, files, and what to do when something fails. The [README](../README.md) lists the commands; [the design](design.md) says why they work as they do. [`skills/adytum/SKILL.md`](../skills/adytum/SKILL.md) is the same guidance as a Claude Code skill.

## Install first

```text
sh scripts/install.sh
adytum doctor
```

Run both before work, and after pulling a new Adytum. `install.sh` builds with the Rust that `rust-toolchain.toml` pins, whatever `cargo` is first on PATH, and installs `~/.local/bin/adytum`. `adytum doctor` names the build (`build`) and warns when the `adytum` on PATH is another one (`on-path`). Every agent on the machine uses that one install: building a private copy somewhere else is how a ledger ends up written by a newer build than the one reading it.

## One cell per identity

Each identity (an account, a person, a project) gets its own desktop cell behind its own wall, named for it:

```text
CELL=adytum-shop-ff WALL=wall_shop sh docs/recipes/firefox.sh
```

A cell's profile keeps its sign-ins across `adytum stop` and `adytum start`, and Firefox starts with the cell. Stop a cell when the work is done.

On a Mac, `adytum app <cell> --label "Shop browser"` makes the owner an app in `~/Applications` that opens the cell's window.

Never delete, recreate or clone a signed-in cell to get past an error. Its sign-ins are in its disk and are not coming back. Read the error's fix; if it does not say what to do, stop and ask the owner.

## The browser

Firefox in a cell always runs as a normal browser, with no remote control port. Agents drive it from outside it: through the Adytum hand, an extension the recipe force-installs, and at the screen. The owner sees the hand at work: its toolbar button shows SI while an agent acts, and its popup lists each action. [The Firefox recipe](recipes/firefox.md) says what it installs and how the hand reaches the browser.

1. `browser_snapshot` (or `adytum browser <cell> snapshot`) lists the page, each element with a ref such as `e12`.
2. `browser_click`, `browser_hover` and `browser_type` act at that element's place on the screen, as a person would.
3. `browser_fill` and `browser_select` set a field from inside the page; `browser_eval` runs JavaScript, in the extension's world by default or in the page's own.
4. Take a new snapshot after the page changes: refs from an old one go stale.

Use the screen tools (`click` at a point, `key`, `type`) for what is not in a page, such as Firefox's own dialogs.

## Drive the screen

Add the cell's MCP server to the agent's client: the command is `adytum`, the arguments `mcp <cell>`. Every screen action answers with a screenshot. Without MCP, the same actions are `adytum screen <cell> ...` and `adytum browser <cell> ...`.

- Look before each step. Coordinates are pixels on the 1280x800 screenshot, from its top left.
- Click a field before typing into it; the window manager gives the keyboard to what was clicked.
- `ctrl+l`, then the address, then `Return` goes to a page. `wait` waits until the screen stops changing, such as after a page loads.
- For long plain text, `clipboard_set` and then `ctrl+v` is faster than typing. Never for a secret.

## Hand the screen to the owner

Sign-ins, passwords, one-time codes, CAPTCHAs, payments and choices that are the owner's go to the owner:

1. Say in the chat what to do, in one or two lines.
2. Call `handoff` (or tell them to run `adytum view <cell> --open`). It opens the screen in their Mac's Screen Sharing, signed in. Command-C and Command-V work in it.
3. Send no input. While they are connected, input is refused with `screen_in_use` anyway, unless `shared` is passed; pass it only when they ask to work alongside.
4. `handoff` returns when they close the view, with a screenshot. Check it before going on.

## Secrets

An agent never reads, types or pastes a password, a code or a view's password, and never puts one in a file or an argument. The owner copies a secret on their Mac and presses Command-V in the view. What they last copied goes to the cell only when they paste or right-click there, and the cell's clipboard is emptied when the view closes. Nothing copied in the cell comes back to the Mac.

With another viewer, `adytum clipboard <cell> set` takes the text on stdin. It serves it for 3 pastes or 60 seconds, then empties the clipboard; `adytum clipboard <cell> clear` empties it at once.

## Files

- In: `adytum cp ./file <cell>:` (or the MCP tool `put_file`) puts it in `~/Inbox`. In a site's file dialog, press `ctrl+l` and type `~/Inbox/<name>`.
- Out: the browser saves downloads to `~/Downloads`. `adytum cp <cell>:Downloads/<name> .` (or `list_downloads` and `get_file`) brings one out.

## Programs that keep running

`adytum exec` returns when every process that holds its output has ended, so a program that stays up, or forks one that does, holds it. Start such a program with `adytum exec --detach <cell> -- <command>`: it runs as a systemd unit of its own, and the command prints the unit's name and how to read its log.

Give work nobody is watching a limit: `adytum exec --timeout <seconds> <cell> -- <command>` stops the whole cell if the command still runs when the time is up, so use it in a cell that holds nothing else you need running. With `--detach` it ends that unit alone.

## When something fails

Every error ends with a fix. Follow it. Some that agents meet:

- `ledger_newer`: a newer Adytum wrote the ledger. Run `sh scripts/install.sh` in an up-to-date checkout, then the command again. The cells are fine.
- `ledger_unreadable`: stop and ask the owner. Do not delete or move anything.
- `screen_in_use`: the owner is viewing the screen. Wait for them.
- A screen command that says the desktop has no screen tools: run `adytum screen <cell> setup` once. It adds what a desktop has now to a cell made by an older Adytum: the window manager, the tools, `~/Inbox` and `~/Downloads`, and the setting that keeps Ubuntu's updates from restarting the desktop.

## Starting over

Starting over throws away every cell and everything in it, sign-ins included, so only the owner decides it. Adytum keeps its ledger at `~/.adytum/adytum.sqlite` (or under `ADYTUM_HOME`) and its VMs in `~/.adytum/lima`. To start over, the owner deletes each cell with `LIMA_HOME=~/.adytum/lima limactl delete --force <name>` for each `adytum-*` name `limactl list` shows there, moves `adytum.sqlite` out of the folder, and runs any `adytum` command, which makes a new ledger.
