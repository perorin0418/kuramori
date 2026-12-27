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

  // 選んだ HDD のシリアルと中身を、選択欄のすぐ下に示す。
  const describe = (select) => {
    const note = select.parentElement.querySelector(".picked");
    const option = select.selectedOptions[0];
    if (!note) return;
    note.textContent = (option && option.dataset.note) || "";
    note.hidden = !note.textContent;
    note.classList.toggle("alert", !!option && option.dataset.alert === "yes");
  };
  // 復元するファイルの件数を、ボタンに示す。
  const count = () => {
    const button = main().querySelector(".counted .main");
    if (!button) return;
    const picked = [...button.form.querySelectorAll("input[data-count]:checked")];
    const files = picked.reduce((sum, box) => sum + Number(box.dataset.count), 0);
    button.textContent = files ? `${files} 件を復元する` : "復元するものを選んでください";
    button.disabled = !files;
  };
  const copy = async (text) => {
    // LAN の http では clipboard を使えないので、選択してコピーする。
    if (navigator.clipboard && window.isSecureContext) return navigator.clipboard.writeText(text);
    const area = Object.assign(document.createElement("textarea"), { value: text });
    document.body.append(area);
    area.select();
    const done = document.execCommand("copy");
    area.remove();
    if (!done) throw new Error("copy");
  };
  const addCopy = (box) => {
    const button = Object.assign(document.createElement("button"), { type: "button", className: "button plain copy", textContent: "コピー" });
    button.addEventListener("click", async () => {
      try { await copy(box.textContent); button.textContent = "コピーしました"; } catch { button.textContent = "コピーできません。選んでコピーしてください"; }
      setTimeout(() => { button.textContent = "コピー"; }, 3000);
    });
    box.parentElement.append(button);
  };
  const enhance = () => {
    main().querySelectorAll("select").forEach(describe);
    main().querySelectorAll(".commands").forEach(addCopy);
    count();
  };
  document.addEventListener("change", (e) => {
    if (e.target.matches("select")) describe(e.target);
    count();
  });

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
      enhance();
      open.forEach((d) => { const at = document.getElementById(d); if (at) at.open = true; });
      if (id) { const at = document.querySelector("#" + CSS.escape(id) + " > summary"); if (at) at.focus(); }
    } catch {
      offline.hidden = false;
    }
  };

  main().dataset.seen = main().innerHTML;
  enhance();
  // 操作の結果の知らせは、読み直しても残らないように、URL から消す。
  if (location.search.includes("done=")) {
    const url = new URL(location.href);
    url.searchParams.delete("done");
    history.replaceState(null, "", url);
  }
  // POST の応答をそのまま表示しているときは、同じ URL を読み直せない。
  if (!document.querySelector("[data-posted]")) {
    let turns = 0;
    setInterval(() => {
      turns += 1;
      if (main().dataset.live === "yes" || turns % 12 === 0) read();
    }, 5000);
  }
})();
