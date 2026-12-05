# Firefox in a cell

This recipe puts Firefox in a desktop cell, in one of two modes on one profile:

- **automation**: Firefox with Marionette, driven by Mozilla's MCP server, [`@mozilla/firefox-devtools-mcp`](https://www.npmjs.com/package/@mozilla/firefox-devtools-mcp), run inside the cell. Use it for sites that allow automation.
- **plain**: Firefox with no automation ports, driven at the screen with `adytum screen` or `adytum mcp`. Use it for sites that refuse an automated browser, such as some sign-ins.

Nothing listens on this machine: Firefox's automation ports are on the guest's loopback, and every tool talks over `adytum exec`. [`firefox.sh`](firefox.sh) runs every step below, and the live test `crates/adytum-cli/tests/desktop.rs` runs it.

```text
CELL=adytum-ff WALL=wall_work MODE=automation sh docs/recipes/firefox.sh
CELL=adytum-ff MODE=plain sh docs/recipes/firefox.sh
```

Run it again to switch modes. It makes and starts the cell only if it is not there or not running, installs only what is missing, and stops the Firefox that runs before starting the other, so the profile and its sign-ins carry over.

## The steps

1. **A desktop cell** behind `WALL` (`wall_default` unless given). `adytum create adytum-ff --desktop` gives the cell's user a display at `DISPLAY=:99`, a window manager, and `~/Inbox` and `~/Downloads`. `adytum view adytum-ff` shows it on this machine; see the [README](../../README.md).
2. **Firefox from Mozilla's APT repository.** The script fetches Mozilla's signing key, checks that its fingerprint is `35BAA0B33E9EB396F59CA838C0BA5CE6DC6315A3` as [Mozilla publishes it](https://support.mozilla.org/kb/install-firefox-linux), and stops if it is not. It then adds the repository with that key as its only signer, prefers its packages over Ubuntu's, and installs `firefox`.
3. **Node.js** 24.22.3 from nodejs.org, checked against the sha256 nodejs.org publishes for it. The MCP server needs Node 20.19 or later, and Ubuntu 24.04 has 18.
4. **The MCP server**, `@mozilla/firefox-devtools-mcp` 0.11.0, installed with npm, which checks each package against the registry's integrity hash.
5. **The profile**, `/home/cell/firefox`, with a small `user.js` that turns off first-run screens and saves downloads to `~/Downloads` without asking.
6. **Firefox**, as the cell's user on the desktop, in the systemd unit `adytum-firefox`. In automation mode it starts with `--marionette` and `--remote-debugging-port 9222`, both on the guest's loopback only; Adytum forwards no guest port. In plain mode it starts with neither.

## Driving it

In automation mode, the MCP server runs in the cell and attaches to that Firefox. An MCP client on this machine starts it as a stdio server:

```text
adytum exec adytum-ff -- firefox-devtools-mcp --connect-existing --marionette-port 2828 --tools pages snapshot input screenshot
```

`--tools` names the tool modules the client gets: pages, snapshots, input and screenshots. The `script` module, which runs JavaScript in the page, is left out. Add modules only when the work needs them. For a client's configuration, the command is `adytum` and the arguments are the rest of that line.

In plain mode, the client starts `adytum mcp adytum-ff`, which drives the screen: screenshots, clicks, keys, typing, the clipboard and files. [Operating a cell](../operating.md) says how an agent works with it.

A plain Firefox shows Mozilla's terms of use and privacy notice on its first start; an automated one skips them. Accepting them is the owner's: hand the screen over with `adytum view adytum-ff --open` and let them click Continue. The recipe does not set Firefox's `SkipTermsOfUse` policy, since setting it accepts the terms for everyone who uses that browser.

## Seeing it

`adytum view adytum-ff --open` opens the screen in the Mac's Screen Sharing and puts the view's password on the Mac's clipboard to paste. Without `--open` it prints a `vnc://127.0.0.1:<port>` address and the password, for any VNC viewer. The screen share starts for the view and stops when it is closed, and its password goes with it.
