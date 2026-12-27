// 5 秒ごとに状態を読み直す。これが動かなくても、すべての操作はできる。
"use strict";
(() => {
  const main = () => document.getElementById("main");
  const offline = document.getElementById("offline");
  let edited = false;
  document.addEventListener("input", () => { edited = true; });
  document.addEventListener("submit", (e) => {
    // 二重に押されないようにする。
    if (e.target.dataset.sent) { e.preventDefault(); return; }
    e.target.dataset.sent = "yes";
    edited = true;
  });
  window.addEventListener("pageshow", (e) => { if (e.persisted) location.reload(); });

  const busy = () => {
    const on = document.activeElement;
    const typing = on && main().contains(on) && ["INPUT", "SELECT", "TEXTAREA"].includes(on.tagName);
    return edited || typing || String(window.getSelection()) !== "";
  };

  const read = async () => {
    if (document.hidden) return;
    try {
      const answer = await fetch(location.pathname + location.search, { headers: { Accept: "text/html" } });
      if (!answer.ok) throw new Error(answer.status);
      offline.hidden = true;
      const next = new DOMParser().parseFromString(await answer.text(), "text/html").getElementById("main");
      // 入力の途中なら、画面を入れ替えない。
      if (!next || busy() || next.innerHTML === main().dataset.seen) return;
      const open = [...main().querySelectorAll("details[open][id]")].map((d) => d.id);
      const seen = next.innerHTML;
      const focus = document.activeElement && document.activeElement.closest("details[id]");
      const id = focus && focus.id;
      main().replaceChildren(...next.childNodes);
      main().dataset.live = next.dataset.live;
      main().dataset.seen = seen;
      open.forEach((d) => { const at = document.getElementById(d); if (at) at.open = true; });
      if (id) { const at = document.querySelector("#" + CSS.escape(id) + " > summary"); if (at) at.focus(); }
    } catch {
      offline.hidden = false;
    }
  };

  main().dataset.seen = main().innerHTML;
  // 操作の結果の知らせは、読み直しても残らないように、URL から消す。
  if (location.search.includes("done=")) {
    const url = new URL(location.href);
    url.searchParams.delete("done");
    history.replaceState(null, "", url);
  }
  // POST の応答をそのまま表示しているときは、同じ URL を読み直せない。
  if (!document.querySelector("[data-posted]")) {
    let count = 0;
    setInterval(() => {
      count += 1;
      if (main().dataset.live === "yes" || count % 12 === 0) read();
    }, 5000);
  }
})();
