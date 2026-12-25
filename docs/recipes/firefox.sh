#!/bin/sh
# Firefox in a desktop cell, as a normal browser: no Marionette, no remote
# debugging port. Agents drive it through the Adytum hand, an extension the
# owner sees at work, and click and type at the screen, with adytum browser,
# adytum screen or adytum mcp.
# Run it again on an existing cell: it makes and installs only what is
# missing, and restarts Firefox on the same profile.
# Usage: CELL=adytum-ff [WALL=wall_x] sh firefox.sh
# docs/recipes/firefox.md says what each step is for.
set -eu
: "${CELL:?set CELL to a cell name, such as adytum-ff}"
WALL="${WALL:-wall_default}"
case "${MODE:-plain}" in
  plain) ;;
  *) echo "firefox.sh: Firefox runs only as a normal browser now, driven with adytum browser, adytum screen or adytum mcp; drop MODE=${MODE}" >&2; exit 2 ;;
esac
x() { adytum exec "$@" </dev/null; }

# A Lima cell with a desktop, made and started only if it is not already.
state=$(adytum ls | awk -v c="$CELL" '$1 == c { print $2 }')
if [ -z "$state" ]; then
  adytum create "$CELL" --desktop --wall "$WALL" --cpus 2 --memory 4096 >/dev/null
  state=stopped
fi
[ "$state" = running ] || adytum start "$CELL" >/dev/null
# What a desktop has now, for a cell made by an older Adytum.
adytum screen "$CELL" setup >/dev/null

# Firefox Developer Edition from Mozilla's APT repository, its signing key
# checked by fingerprint. Developer Edition is Firefox with one difference
# that matters here: it can load the hand, which Mozilla has not signed.
if ! x "$CELL" -- test -x /usr/bin/firefox-devedition 2>/dev/null; then
x --root "$CELL" -- env DEBIAN_FRONTEND=noninteractive apt-get update -q >/dev/null
x --root "$CELL" -- env DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends ca-certificates curl gnupg >/dev/null
x --root "$CELL" -- install -d -m 0755 /etc/apt/keyrings
x --root "$CELL" -- curl -fsSL --proto =https -o /etc/apt/keyrings/packages.mozilla.org.asc https://packages.mozilla.org/apt/repo-signing-key.gpg
fpr=$(x "$CELL" -- gpg --show-keys --with-colons /etc/apt/keyrings/packages.mozilla.org.asc | awk -F: '$1 == "fpr" { print $10 }')
[ "$fpr" = 35BAA0B33E9EB396F59CA838C0BA5CE6DC6315A3 ] || { echo "firefox.sh: Mozilla's key has the fingerprint '$fpr'" >&2; exit 1; }
printf 'Types: deb\nURIs: https://packages.mozilla.org/apt\nSuites: mozilla\nComponents: main\nSigned-By: /etc/apt/keyrings/packages.mozilla.org.asc\n' |
  adytum exec --root "$CELL" -- tee /etc/apt/sources.list.d/mozilla.sources >/dev/null
printf 'Package: *\nPin: origin packages.mozilla.org\nPin-Priority: 1000\n' |
  adytum exec --root "$CELL" -- tee /etc/apt/preferences.d/mozilla >/dev/null
x --root "$CELL" -- env DEBIAN_FRONTEND=noninteractive apt-get update -q >/dev/null
x --root "$CELL" -- env DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends firefox-devedition >/dev/null
fi

# Firefox's SkipTermsOfUse policy: whoever runs this recipe accepts
# Mozilla's terms of use for the cell's browser, so its first start goes
# straight to the browser instead of a screen only a person could pass.
x --root "$CELL" -- install -d -m 0755 /etc/firefox/policies
x --root "$CELL" -- python3 -c '
import json
path = "/etc/firefox/policies/policies.json"
try:
    data = json.load(open(path))
except (FileNotFoundError, ValueError):
    data = {}
data.setdefault("policies", {})["SkipTermsOfUse"] = True
json.dump(data, open(path, "w"), indent=2)
'

# The Adytum hand: its extension, force-installed by policy, and the native
# host it talks to. adytum browser setup says what it installs.
adytum browser "$CELL" setup >/dev/null

# A profile of the cell's user's own, with a few first-run screens off,
# downloads saved to ~/Downloads without asking, and the last tabs back
# after a restart.
x "$CELL" -- mkdir -p /home/cell/firefox /home/cell/Downloads
printf '%s\n' \
  'user_pref("browser.shell.checkDefaultBrowser", false);' \
  'user_pref("browser.aboutwelcome.enabled", false);' \
  'user_pref("datareporting.policy.dataSubmissionEnabled", false);' \
  'user_pref("browser.startup.page", 3);' \
  'user_pref("browser.download.folderList", 2);' \
  'user_pref("browser.download.dir", "/home/cell/Downloads");' \
  'user_pref("browser.download.useDownloadDir", true);' |
  adytum exec "$CELL" -- tee /home/cell/firefox/user.js >/dev/null

# One Firefox at a time on the profile: stop the one running. Its unit is
# enabled, so Firefox comes back when the cell starts, and when its last
# window is closed.
x --root "$CELL" -- systemctl stop adytum-firefox >/dev/null 2>&1 || true
x --root "$CELL" -- systemctl reset-failed adytum-firefox >/dev/null 2>&1 || true
adytum exec --root "$CELL" -- tee /etc/systemd/system/adytum-firefox.service >/dev/null <<'UNIT'
[Unit]
Description=Firefox on the Adytum desktop
Requires=adytum-display.service
After=adytum-display.service adytum-wm.service

[Service]
User=cell
Group=cell
Environment=DISPLAY=:99 HOME=/home/cell
ExecStart=/usr/bin/firefox-devedition --no-remote --profile /home/cell/firefox
Restart=always
RestartSec=3
# Firefox alone is told to stop, and closes its own processes, so its tabs
# and sign-ins are saved.
KillMode=mixed

[Install]
WantedBy=multi-user.target
UNIT
x --root "$CELL" -- systemctl daemon-reload
x --root "$CELL" -- systemctl enable --now adytum-firefox >/dev/null 2>&1
adytum screen "$CELL" wait --timeout 30 >/dev/null || true
# The hand connects once Firefox has loaded it.
i=0
until adytum browser "$CELL" tabs >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -lt 30 ] || { echo "firefox.sh: Firefox started, but the hand did not answer within 60 s" >&2; exit 1; }
  sleep 2
done
echo "firefox.sh: $CELL is ready; open it with: adytum view $CELL --open"
[ "$(uname)" != Darwin ] || echo "firefox.sh: for an app in ~/Applications that does that: adytum app $CELL"
