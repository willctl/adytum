"use strict";
// The Adytum hand's part in a page. It runs in the extension's own world,
// apart from the page's scripts, so the page sees nothing of it: no element,
// no global, no listener. It keeps the elements a snapshot named, so a later
// action finds the same one by its ref.

if (!globalThis.adytumHand) {
  const byRef = new Map();
  const refOf = new WeakMap();
  let next = 1;

  const INTERACTIVE = [
    "a[href]", "button", "input", "select", "textarea", "summary", "label[for]",
    "[role=button]", "[role=link]", "[role=checkbox]", "[role=radio]", "[role=tab]", "[role=menuitem]",
    "[role=option]", "[role=switch]", "[role=combobox]", "[role=textbox]", "[role=searchbox]",
    "[contenteditable='']", "[contenteditable=true]", "[onclick]", "[tabindex]:not([tabindex='-1'])",
  ].join(",");
  const TEXT = "h1,h2,h3,h4,h5,h6,p,li,td,th,dt,dd,legend,caption,figcaption,[role=heading],[role=alert],[role=status],[role=dialog]";

  const squeeze = (s, n) => {
    const t = String(s || "").replace(/\s+/g, " ").trim();
    return t.length > n ? `${t.slice(0, n - 1)}…` : t;
  };

  function shown(el) {
    const r = el.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return false;
    const s = getComputedStyle(el);
    return s.visibility !== "hidden" && s.display !== "none" && Number(s.opacity) > 0;
  }

  function ref(el) {
    let r = refOf.get(el);
    if (!r) {
      r = `e${next++}`;
      refOf.set(el, r);
      byRef.set(r, el);
    }
    return r;
  }

  function role(el) {
    const given = el.getAttribute("role");
    if (given) return given;
    const tag = el.tagName.toLowerCase();
    if (tag === "a") return "link";
    if (tag === "select") return "combobox";
    if (tag === "textarea") return "textbox";
    if (tag === "summary") return "button";
    if (tag === "label") return "label";
    if (tag === "input") {
      const type = (el.getAttribute("type") || "text").toLowerCase();
      if (["button", "submit", "reset", "image"].includes(type)) return "button";
      if (["checkbox", "radio", "range", "file"].includes(type)) return type;
      if (type === "search") return "searchbox";
      return type === "text" ? "textbox" : `textbox:${type}`;
    }
    if (el.isContentEditable) return "textbox";
    return tag;
  }

  function name(el) {
    const label = el.getAttribute("aria-label");
    if (label) return label;
    const by = el.getAttribute("aria-labelledby");
    if (by) {
      const text = by.split(/\s+/).map((id) => document.getElementById(id)?.innerText || "").join(" ");
      if (text.trim()) return text;
    }
    if (el.id) {
      const lab = document.querySelector(`label[for="${CSS.escape(el.id)}"]`);
      if (lab?.innerText.trim()) return lab.innerText;
    }
    const wrapped = el.closest("label");
    if (wrapped && wrapped !== el && wrapped.innerText.trim()) return wrapped.innerText;
    for (const attr of ["placeholder", "alt", "title", "name"]) {
      const v = el.getAttribute(attr);
      if (v) return v;
    }
    if (el.tagName === "INPUT" && ["button", "submit", "reset"].includes(el.type)) return el.value;
    return el.innerText || el.textContent || "";
  }

  // What a field holds, without ever showing a password.
  function state(el) {
    const bits = [];
    if (el.disabled) bits.push("disabled");
    if (el.tagName === "INPUT" && (el.type === "checkbox" || el.type === "radio")) bits.push(el.checked ? "checked" : "unchecked");
    else if (el.tagName === "INPUT" && el.type === "password") bits.push(el.value ? "filled" : "empty");
    else if (el.tagName === "SELECT") bits.push(`= ${squeeze(el.selectedOptions[0]?.text, 60)}`);
    else if (el.tagName === "INPUT" || el.tagName === "TEXTAREA") bits.push(el.value ? `= ${squeeze(el.value, 60)}` : "empty");
    if (el.tagName === "A" && el.href) bits.push(`-> ${squeeze(el.href, 100)}`);
    if (document.activeElement === el) bits.push("focused");
    return bits.length ? ` (${bits.join(", ")})` : "";
  }

  function snapshot(max) {
    const lines = [];
    let more = 0;
    const seen = new Set();
    const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_ELEMENT);
    for (let el = walker.currentNode; el; el = walker.nextNode()) {
      if (!(el instanceof Element)) continue;
      const interactive = el.matches(INTERACTIVE);
      const text = !interactive && el.matches(TEXT);
      if (!interactive && !text) continue;
      if (!shown(el)) continue;
      let line;
      if (interactive) {
        line = `[${ref(el)}] ${role(el)} "${squeeze(name(el), 80)}"${state(el)}`;
      } else {
        // Text only once: a cell inside a row already listed is skipped.
        if ([...seen].some((s) => s.contains(el))) continue;
        const t = squeeze(el.innerText, 160);
        if (!t) continue;
        seen.add(el);
        line = /^H\d$/.test(el.tagName) || el.getAttribute("role") === "heading" ? `heading "${t}"` : `text "${t}"`;
      }
      if (lines.length < max) lines.push(line);
      else more++;
    }
    if (more) lines.push(`… ${more} more lines; ask with a higher max_lines, or use text`);
    return { url: location.href, title: document.title, lines };
  }

  function element(r) {
    const el = byRef.get(r);
    if (!el || !el.isConnected) throw new Error(`${r} is not on the page any more: take a new snapshot`);
    return el;
  }

  // Where to click on the screen: the middle of the element, scrolled into
  // view, in the display's pixels.
  function point(r) {
    const el = element(r);
    el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
    const box = el.getBoundingClientRect();
    if (box.width < 1 || box.height < 1) throw new Error(`${r} takes no space on the page`);
    const scale = window.devicePixelRatio || 1;
    return {
      x: Math.round((window.mozInnerScreenX + box.left + box.width / 2) * scale),
      y: Math.round((window.mozInnerScreenY + box.top + box.height / 2) * scale),
    };
  }

  // Sets a field's value the way a page's own frameworks notice: through the
  // element type's own setter, then input and change.
  function fill(r, value) {
    const el = element(r);
    el.focus();
    if (el.isContentEditable) {
      el.textContent = value;
    } else {
      const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value").set.call(el, value);
    }
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return state(el);
  }

  function select(r, wanted) {
    const el = element(r);
    if (el.tagName !== "SELECT") throw new Error(`${r} is a ${role(el)}, not a list to choose from`);
    const option = [...el.options].find((o) => o.value === wanted) || [...el.options].find((o) => squeeze(o.text, 200) === squeeze(wanted, 200));
    if (!option) throw new Error(`${r} has no option "${wanted}": ${[...el.options].map((o) => squeeze(o.text, 40)).join(" | ")}`);
    el.value = option.value;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return state(el);
  }

  function click(r) {
    const el = element(r);
    el.scrollIntoView({ block: "center", behavior: "instant" });
    el.click();
    return role(el);
  }

  function focus(r) {
    element(r).focus();
    return true;
  }

  function scroll(r, dy) {
    if (r) element(r).scrollIntoView({ block: "center", behavior: "instant" });
    else window.scrollBy(0, dy || window.innerHeight * 0.8);
    return { x: window.scrollX, y: window.scrollY };
  }

  function text(max) {
    return squeeze((document.body || document.documentElement).innerText, max);
  }

  function has(selector, words) {
    if (selector && !document.querySelector(selector)) return false;
    if (words && !(document.body?.innerText || "").includes(words)) return false;
    return true;
  }

  globalThis.adytumHand = { snapshot, point, fill, select, click, focus, scroll, text, has };
}
