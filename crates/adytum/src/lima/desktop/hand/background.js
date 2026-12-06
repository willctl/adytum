"use strict";
// The Adytum hand: this cell's agents ask through the native host
// adytum_browser, and this page does it. Firefox itself runs as a normal
// browser, with no remote control port. The owner sees the work: the
// toolbar button shows SI while an agent acts, and its popup lists every
// action. Nothing is added to the pages.

const HOST = "adytum_browser";
const LOG_SIZE = 300;
const log = [];
let port = null;
let busy = 0;
let quietAt = 0;

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function badge() {
  const acting = busy > 0 || Date.now() < quietAt;
  browser.browserAction.setBadgeText({ text: acting ? "SI" : "" });
  browser.browserAction.setBadgeBackgroundColor({ color: "#b45309" });
  const title = !port ? "Adytum: its native host is not running" : acting ? "Adytum: an agent is acting in this browser" : "Adytum: no agent is acting";
  browser.browserAction.setTitle({ title });
}

function connect() {
  try {
    port = browser.runtime.connectNative(HOST);
  } catch (e) {
    port = null;
    badge();
    setTimeout(connect, 5000);
    return;
  }
  port.onMessage.addListener(answer);
  port.onDisconnect.addListener(() => {
    port = null;
    badge();
    setTimeout(connect, 5000);
  });
  badge();
}

// What the log shows of a request: never a typed value or a script's text.
function summary(action, a) {
  const parts = [];
  if (a.url) parts.push(a.url);
  if (a.ref) parts.push(a.ref);
  if (a.tab != null) parts.push(`tab ${a.tab}`);
  if (a.go) parts.push(a.go);
  if (a.world) parts.push(`${a.world} world`);
  if (typeof a.code === "string") parts.push(`${a.code.length} characters of script`);
  if (typeof a.value === "string") parts.push(`${a.value.length} characters`);
  if (a.selector) parts.push(a.selector);
  return `${action} ${parts.join(", ")}`.trim();
}

async function answer(message) {
  const { id, action, args = {} } = message;
  const entry = { at: new Date().toISOString(), what: summary(action, args), ok: null };
  log.push(entry);
  if (log.length > LOG_SIZE) log.shift();
  busy++;
  badge();
  try {
    const run = ACTIONS[action];
    if (!run) throw new Error(`there is no action ${action}; there are ${Object.keys(ACTIONS).join(", ")}`);
    const result = await run(args);
    entry.ok = true;
    port?.postMessage({ id, ok: true, result });
  } catch (e) {
    entry.ok = false;
    entry.error = String(e?.message || e);
    port?.postMessage({ id, ok: false, error: entry.error });
  } finally {
    busy--;
    quietAt = Date.now() + 3000;
    badge();
    setTimeout(badge, 3100);
  }
}

function about(tab) {
  return { tab: tab.id, url: tab.url, title: tab.title, loading: tab.status !== "complete", active: tab.active };
}

async function tabOf(a) {
  if (a.tab != null) return browser.tabs.get(Number(a.tab));
  const [tab] = await browser.tabs.query({ active: true, lastFocusedWindow: true });
  if (!tab) throw new Error("no tab is open");
  return tab;
}

// Waits for the tab's next load to finish, up to the timeout.
function loaded(tabId, timeoutMs) {
  return new Promise((done) => {
    const finish = () => {
      browser.tabs.onUpdated.removeListener(watch);
      clearTimeout(timer);
      done();
    };
    const watch = (id, change) => {
      if (id === tabId && change.status === "complete") finish();
    };
    const timer = setTimeout(finish, timeoutMs);
    browser.tabs.onUpdated.addListener(watch);
  });
}

async function settle(tabId, a, start) {
  const timeout = 1000 * (a.timeout_seconds || 30);
  const waiting = loaded(tabId, timeout);
  await start();
  await waiting;
  return about(await browser.tabs.get(tabId));
}

// A ref is e12 in the top frame, or f<frame>:e12 in another.
function target(tab, ref) {
  const m = /^(?:f(\d+):)?(e\d+)$/.exec(String(ref || ""));
  if (!m) throw new Error(`"${ref}" is not a ref from a snapshot, such as e12 or f3:e12`);
  return { where: { tabId: tab.id, frameIds: [Number(m[1] || 0)] }, ref: m[2] };
}

function hand(name, args) {
  return globalThis.adytumHand[name](...args);
}

async function inPage(where, name, args) {
  await browser.scripting.executeScript({ target: where, files: ["page.js"] });
  const results = await browser.scripting.executeScript({ target: where, func: hand, args: [name, args] });
  return results;
}

async function one(where, name, args) {
  const [r] = await inPage(where, name, args);
  if (!r) throw new Error("the page did not answer: it may be one Firefox keeps extensions out of");
  if (r.error) throw new Error(String(r.error?.message || r.error));
  return r.result;
}

// Brings the tab to the front of its window and the window to the front, so
// what the screen shows is that tab.
async function front(tab) {
  await browser.tabs.update(tab.id, { active: true });
  await browser.windows.update(tab.windowId, { focused: true });
}

// Runs the agent's script as the body of an async function, in the page's
// own world or the extension's, and gives back its value as JSON.
async function runScript(code) {
  const body = /\breturn\b|;|\n/.test(code) ? code : `return (${code});`;
  const value = await new Function(`return (async () => {\n${body}\n})();`)();
  const seen = new WeakSet();
  const json = JSON.stringify(value, (key, v) => {
    if (typeof Element !== "undefined" && v instanceof Element) {
      return `<${v.tagName.toLowerCase()}${v.id ? `#${v.id}` : ""}${v.className && typeof v.className === "string" ? `.${v.className.trim().split(/\s+/).join(".")}` : ""}>`;
    }
    if (typeof v === "object" && v !== null) {
      if (seen.has(v)) return "[seen]";
      seen.add(v);
    }
    if (typeof v === "function") return `[function ${v.name || ""}]`;
    if (v === undefined) return null;
    return v;
  });
  return json === undefined ? "null" : json.length > 200000 ? JSON.stringify(`${json.slice(0, 200000)}… cut`) : json;
}

const ACTIONS = {
  async tabs() {
    return (await browser.tabs.query({})).map(about);
  },

  async open(a) {
    if (!a.url) throw new Error("open needs a url");
    if (a.new_tab) {
      const tab = await browser.tabs.create({ url: "about:blank", active: true });
      return settle(tab.id, a, () => browser.tabs.update(tab.id, { url: a.url }));
    }
    const tab = await tabOf(a);
    await front(tab);
    return settle(tab.id, a, () => browser.tabs.update(tab.id, { url: a.url }));
  },

  async go(a) {
    const tab = await tabOf(a);
    const how = { back: () => browser.tabs.goBack(tab.id), forward: () => browser.tabs.goForward(tab.id), reload: () => browser.tabs.reload(tab.id) }[a.go];
    if (!how) throw new Error("go is back, forward or reload");
    return settle(tab.id, a, how);
  },

  async activate(a) {
    const tab = await tabOf(a);
    await front(tab);
    return about(await browser.tabs.get(tab.id));
  },

  async close(a) {
    const tab = await tabOf(a);
    await browser.tabs.remove(tab.id);
    return { closed: tab.id };
  },

  async snapshot(a) {
    const tab = await tabOf(a);
    const max = a.max_lines || 400;
    const results = await inPage({ tabId: tab.id, allFrames: true }, "snapshot", [max]);
    const lines = [];
    for (const r of results.sort((x, y) => x.frameId - y.frameId)) {
      if (!r.result) continue;
      const prefix = r.frameId ? `f${r.frameId}:` : "";
      if (r.frameId) lines.push(`frame f${r.frameId} ${r.result.url}`);
      for (const line of r.result.lines) lines.push(prefix ? line.replace(/^\[(e\d+)\]/, `[${prefix}$1]`) : line);
    }
    return { ...about(tab), lines };
  },

  async text(a) {
    const tab = await tabOf(a);
    return { ...about(tab), text: await one({ tabId: tab.id, frameIds: [0] }, "text", [a.max_chars || 20000]) };
  },

  // The screen point of an element, for a real click or real keys.
  async point(a) {
    const tab = await tabOf(a);
    await front(tab);
    const { where, ref } = target(tab, a.ref);
    return one(where, "point", [ref]);
  },

  async click(a) {
    const tab = await tabOf(a);
    const { where, ref } = target(tab, a.ref);
    return { clicked: await one(where, "click", [ref]) };
  },

  async focus(a) {
    const tab = await tabOf(a);
    await front(tab);
    const { where, ref } = target(tab, a.ref);
    return one(where, "focus", [ref]);
  },

  async fill(a) {
    if (typeof a.value !== "string") throw new Error("fill needs a value");
    const tab = await tabOf(a);
    const { where, ref } = target(tab, a.ref);
    return { now: await one(where, "fill", [ref, a.value]) };
  },

  async select(a) {
    const tab = await tabOf(a);
    const { where, ref } = target(tab, a.ref);
    return { now: await one(where, "select", [ref, String(a.value)]) };
  },

  async scroll(a) {
    const tab = await tabOf(a);
    if (a.ref) {
      const { where, ref } = target(tab, a.ref);
      return one(where, "scroll", [ref, 0]);
    }
    return one({ tabId: tab.id, frameIds: [0] }, "scroll", [null, a.dy || 0]);
  },

  async wait(a) {
    const tab = await tabOf(a);
    const until = Date.now() + 1000 * (a.timeout_seconds || 15);
    for (;;) {
      const results = await inPage({ tabId: tab.id, allFrames: true }, "has", [a.selector || "", a.text || ""]).catch(() => []);
      const found = results.some((r) => r.result === true);
      if (found !== Boolean(a.gone)) return { ...about(await browser.tabs.get(tab.id)), met: true };
      if (Date.now() > until) return { ...about(await browser.tabs.get(tab.id)), met: false };
      await sleep(250);
    }
  },

  async eval(a) {
    if (typeof a.code !== "string") throw new Error("eval needs code");
    const tab = await tabOf(a);
    const frame = Number(a.frame || 0);
    const world = a.world === "page" ? "MAIN" : "ISOLATED";
    const [r] = await browser.scripting.executeScript({ target: { tabId: tab.id, frameIds: [frame] }, world, func: runScript, args: [a.code] });
    if (!r) throw new Error("the page did not answer");
    if (r.error) {
      const said = String(r.error?.message || r.error);
      throw new Error(world === "MAIN" && /Content Security Policy|unsafe-eval|call to Function\(\)/i.test(said) ? `${said} (the page's own policy forbids scripts made from text in its world; use the extension's world, which still sees the whole page)` : said);
    }
    return JSON.parse(r.result);
  },

  async screenshot(a) {
    const tab = await tabOf(a);
    await front(tab);
    await sleep(150);
    return { ...about(tab), png: await browser.tabs.captureVisibleTab(tab.windowId, { format: "png" }) };
  },

  async log() {
    return log;
  },
};

connect();
