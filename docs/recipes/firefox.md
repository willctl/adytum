# Firefox in a cell

This recipe puts Firefox in a desktop cell as a normal browser: no Marionette, no remote debugging port, nothing listening for a driver. Agents drive it from outside it in two ways, both of which the owner can watch:

- **The Adytum hand**, an extension force-installed in that Firefox. It lists tabs, opens pages, reads a page as a snapshot with a ref for each element, fills fields, chooses options, runs JavaScript in the page and takes screenshots of a tab. Its toolbar button shows SI while an agent acts, and its popup lists every action.
- **The screen**, with `xdotool`: the hand says where an element is, and a click or typing lands there as a person's would. `adytum browser` clicks, hovers and types this way.

[`firefox.sh`](firefox.sh) runs every step below, and the live test `crates/adytum-cli/tests/desktop.rs` runs it.

```text
CELL=adytum-ff WALL=wall_work sh docs/recipes/firefox.sh
```

Run it again on an existing cell: it makes and starts the cell only if it is not there or not running, installs only what is missing, brings the desktop up to date (`adytum screen <cell> setup`), updates the hand, and restarts Firefox on the same profile, so its sign-ins carry over. It refuses any `MODE` other than `plain`: there is no automation mode.

## The steps

1. **A desktop cell** behind `WALL` (`wall_default` unless given). `adytum create adytum-ff --desktop` gives the cell's user a display at `DISPLAY=:99`, a window manager, and `~/Inbox` and `~/Downloads`. `adytum view adytum-ff` shows it on this machine; see the [README](../../README.md).
2. **Firefox Developer Edition from Mozilla's APT repository.** The script fetches Mozilla's signing key, checks that its fingerprint is `35BAA0B33E9EB396F59CA838C0BA5CE6DC6315A3` as [Mozilla publishes it](https://support.mozilla.org/kb/install-firefox-linux), and stops if it is not. It then adds the repository with that key as its only signer, prefers its packages over Ubuntu's, and installs `firefox-devedition`. Developer Edition is the release Firefox with one difference that matters here: it can load an extension Mozilla has not signed, such as the hand.
3. **Firefox's `SkipTermsOfUse` policy**, merged into `/etc/firefox/policies/policies.json`. Running the recipe accepts Mozilla's terms of use for the cell's browser, so its first start goes straight to the browser.
4. **The hand**, through `adytum browser <cell> setup`: its files in `/usr/local/lib/adytum/hand`, the extension packed with a version newer than the last, the native messaging manifest `/usr/lib/mozilla/native-messaging-hosts/adytum_browser.json`, the `ExtensionSettings` policy that force-installs it, and a default preference in Developer Edition's folder that turns off its check for Mozilla's signature.
5. **The profile**, `/home/cell/firefox`, with a small `user.js` that turns off first-run screens, saves downloads to `~/Downloads` without asking, and opens the last tabs again after a restart.
6. **Firefox**, as the cell's user on the desktop, in the systemd unit `adytum-firefox`, with no remote control flag. The unit is enabled, so Firefox starts with the cell, and it starts again if it is quit; `systemctl stop adytum-firefox` stops it. The recipe then waits until the hand answers.

## How the hand works

The extension's background page connects to its native host, `host.py`, which Firefox starts as the cell's user. The host serves a Unix socket in `~/.adytum-hand`, a folder only that user can open. `adytum browser` runs `host.py call` in the cell through `adytum exec`, which passes the request on stdin and prints the answer. Nothing listens on a port, in the cell or on this machine.

A page sees nothing of the hand: its part in a page runs in the extension's own world, apart from the page's scripts, and adds no element, global or listener. JavaScript can run in either world: the extension's (the default), which sees the whole page and is safe from it, or the page's own, among its scripts, where a page's policy may forbid it. The hand never reads cookies, and a snapshot shows a password field only as filled or empty.

The owner sees the work: the hand's toolbar button shows SI while an agent acts and for three seconds after, and its popup lists the last 300 actions, never a typed value or a script's text.

## Driving it

```text
adytum browser adytum-ff open '{"url":"https://example.com"}'
adytum browser adytum-ff snapshot            # [e12] button "Sign in" ...
adytum browser adytum-ff click '{"ref":"e12"}'
printf '%s' '{"ref":"e3","text":"hello","submit":true}' | adytum browser adytum-ff type
adytum browser adytum-ff eval '{"code":"document.title"}'
adytum browser adytum-ff screenshot '{"file":"tab.png"}'
```

The actions are `tabs`, `open`, `go`, `activate`, `close`, `snapshot`, `text`, `wait`, `eval`, `screenshot`, `fill`, `select`, `focus`, `scroll` and `log`, which the hand does, and `click`, `hover` and `type`, which act at the screen (`click` with `"dom": true` clicks from inside the page). Arguments are one JSON object, after the action or on stdin; a value that must stay out of the process list goes on stdin. Anything but a read is refused while the owner views the screen, unless `--shared`.

An MCP client starts `adytum mcp adytum-ff`: the same actions are its `browser_*` tools, beside the screen, clipboard and file tools. [Operating a cell](../operating.md) says how an agent works with it.

## Seeing it

`adytum view adytum-ff --open` opens the screen in the Mac's Screen Sharing, signed in, and takes pastes from the Mac's clipboard; `adytum app adytum-ff` makes an app that does it. Without `--open` it prints a `vnc://127.0.0.1:<port>` address and the password, for any VNC viewer. The screen share starts for the view and stops when it is closed, and its password goes with it.
