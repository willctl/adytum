"use strict";
// Lists the hand's log, newest first, so the owner sees every action.
browser.runtime.getBackgroundPage().then((page) => {
  const list = document.getElementById("log");
  const entries = [...page.log].reverse();
  if (!entries.length) list.textContent = "Nothing yet.";
  for (const e of entries) {
    const item = document.createElement("li");
    const time = document.createElement("time");
    time.textContent = e.at.slice(11, 19);
    item.append(time, e.what + (e.ok === false ? `: ${e.error}` : ""));
    if (e.ok === false) item.className = "failed";
    list.append(item);
  }
});
