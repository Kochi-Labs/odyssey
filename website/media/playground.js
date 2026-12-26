// A self-contained sample library. Every launch starts with a fresh copy.
(() => {
  const dialog = document.querySelector("#playground");
  const find = selector => dialog.querySelector(selector);
  const workflows = {
    split: ["Split view", "Select an item and move it to the other pane, or drag it across."],
    filter: ["Filter", "Type “moon” to narrow the list. Clear the filter to see everything."],
    preview: ["Preview", "Select a file or folder to see its contents."],
    color: ["Folder colors", "Select a folder, then choose a color."],
    trash: ["Trash & undo", "Move an item to Trash, then use Undo or Ctrl+Z to restore it."]
  };
  const icons = {
    split: "M3 5h18v14H3z M12 5v14",
    filter: "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0Zm-2 5 6 6",
    preview: "M2 12Q12-3 22 12 12 27 2 12ZM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0",
    color: "M2 6q0-2 2-2h5l3 3h8q2 0 2 2v9q0 2-2 2H4q-2 0-2-2zM2 10h20",
    trash: "M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4 0v-7",
    undo: "M9 4 3 10l6 6M4 10h10q7 0 7 7v2",
    reset: "M3 4v6h6M3 10a9 9 0 1 1 1 7",
    close: "M5 5l14 14M5 19 19 5",
    next: "M3 12h18m-7-7 7 7-7 7",
    back: "M21 12H3m7-7-7 7 7 7",
    check: "m4 12 5 5L20 6"
  };
  const icon = key => '<svg aria-hidden="true" viewBox="0 0 24 24"><path d="' + icons[key] + '"/></svg>';
  const colors = {Blue:"#249cf0", Gold:"#f9bf26", Violet:"#9262db", Teal:"#15b4b3", Coral:"#fc6459"};
  const library = [
    {name:"Mountains.webp", photo:"mountains.webp"},
    {name:"Albums", color:"Gold", contents:["Concerts", "Moon shots", "Portraits"]},
    {name:"Design", color:"Blue", contents:["Icons", "Layouts"]},
    {name:"Moon.txt", text:"Tonight’s shoot\n\nMeet at the overlook before sunset. Bring the tripod and a warm coat."},
    {name:"Projects", color:"Blue", contents:["Odyssey", "Field guide"]},
    {name:"Moon shots", color:"Violet", contents:["First light.jpg", "Eclipse.jpg"]},
    {name:"Cover.jpg", photo:"cover.jpg"},
    {name:"Notes.txt", text:"On the trail\n\nLook for the quiet stretch of forest just past the bend."},
    {name:"Photos", color:"Teal", contents:["Landscapes", "Wildlife"], pane:1},
    {name:"Portfolio", color:"Blue", contents:["Selected works"], pane:1}
  ];
  const thumbnail = file => file.color
    ? `<span class="pg-folder" style="--folder:${colors[file.color]}"></span>`
    : file.photo ? `<img src="media/${file.photo}" alt="">` : '<span class="pg-page"></span>';
  const button = (action, label, symbol) =>
    `<button data-action="${action}">${icon(symbol)}${label}</button>`;
  let files, mode, selected, removed;
  dialog.setAttribute("aria-labelledby", "pg-title");
  dialog.setAttribute("aria-describedby", "pg-hint");
  dialog.innerHTML = `
    <div class="pg-top">
      <img src="media/odyssey.svg?v=ice" alt="" width="30" height="30"><b id="pg-title">Odyssey</b>
      <span>Sample files</span>
      ${button("reset","Reset","reset")}
      <button data-action="close" aria-label="Close interactive demo">${icon("close")}</button>
    </div>
    <div class="pg-shell">
      <div role="group" aria-label="Try another feature" class="pg-modes">
        ${Object.entries(workflows).map(([key,[label]]) =>
          `<button data-mode="${key}">${icon(key)}${label}</button>`).join("")}
      </div>
      <div class="pg-main">
        <p id="pg-hint"></p>
        <div class="pg-actions"></div>
        <div class="pg-work"></div>
        <div class="pg-status" role="status"></div>
      </div>
    </div>`;
  const work = find(".pg-work");
  const actions = find(".pg-actions");
  const status = find(".pg-status");
  function reset() {
    files = library.map((file, id) => ({pane:0, ...file, id}));
    removed = [];
    switchMode(mode);
  }
  function switchMode(key) {
    mode = key;
    dialog.dataset.mode = mode;
    for (const tab of dialog.querySelectorAll("[data-mode]")) {
      tab.setAttribute("aria-pressed", tab.dataset.mode === key);
    }
    find("#pg-hint").textContent = workflows[key][1];
    actions.innerHTML = {
      filter: `${icon("filter")}<input type="search" aria-label="Filter sample files" placeholder="Filter by name" autocomplete="off">`,
      preview: "",
      color: Object.entries(colors).map(([label, color]) =>
        `<button class="pg-swatch" aria-label="${label}" title="${label}" data-color="${label}" style="background:${color}">${icon("check")}</button>`).join(""),
      trash: button("trash", "Move to Trash", "trash") + button("undo", "Undo", "undo"),
      split: button("move", "Move to Archive", "next")
    }[mode];
    selected = null;
    render();
    if (mode === "filter" && dialog.open) find("input").focus();
  }
  function render(message = "") {
    const query = find("input")?.value.trim().toLowerCase() || "";
    const shown = files.filter(file => file.pane >= 0 &&
      (mode !== "color" || file.color) && file.name.toLowerCase().includes(query));
    if (!shown.includes(selected)) selected = shown[0];
    const pane = (title, items, index) => `
      <div class="pg-pane" data-pane="${index}" role="group" aria-label="${title}">
        <div class="pg-path">${icon("color")}${title}</div>
        <div class="pg-items">
          ${items.map(file => `<button data-file="${file.id}" draggable="${mode === "split"}" aria-pressed="${file === selected}">
            ${thumbnail(file)}<span>${file.name}</span></button>`).join("") || '<p>No items</p>'}
        </div>
      </div>`;
    work.innerHTML = mode === "split"
      ? pane("Studio", shown.filter(f => !f.pane), 0) + pane("Archive", shown.filter(f => f.pane), 1)
      : pane(mode === "color" ? "Folders" : "Library", shown, 0);
    if (mode === "preview" && selected) {
      const content = selected.photo ? thumbnail(selected)
        : selected.text || selected.contents.map(name => `<span>${icon("color")}${name}</span>`).join("");
      work.insertAdjacentHTML("beforeend", `<div class="pg-preview"><div>${content}</div><b>${selected.name}</b></div>`);
    }
    for (const swatch of actions.querySelectorAll("[data-color]")) {
      swatch.disabled = !selected;
      swatch.setAttribute("aria-pressed", swatch.dataset.color === selected?.color);
    }
    if (mode === "split") {
      const move = find('[data-action="move"]');
      move.disabled = !selected;
      move.innerHTML = selected?.pane ? icon("back")+"Move to Studio" : icon("next")+"Move to Archive";
    }
    if (mode === "trash") {
      find('[data-action="trash"]').disabled = !selected;
      find('[data-action="undo"]').disabled = !removed.length;
    }
    status.textContent = message || `${shown.length} item${shown.length === 1 ? "" : "s"}` +
      (selected ? " · " + selected.name + " selected" : "");
  }
  function move() {
    selected.pane = 1 - selected.pane;
    render(selected.name + " moved to " + (selected.pane ? "Archive" : "Studio"));
  }
  function undo() {
    if (!removed.length) return;
    const previous = removed.pop();
    selected = previous.file;
    selected.pane = previous.pane;
    render(selected.name + " restored");
  }
  dialog.addEventListener("input", () => render());
  dialog.addEventListener("click", event => {
    if (event.target === dialog) return dialog.close();
    const target = event.target.closest("button");
    if (!target) return;
    const data = target.dataset;
    if (data.mode) return switchMode(data.mode);
    if (data.file !== undefined) {
      selected = files[data.file];
      render();
      find(`[data-file="${selected.id}"]`).focus({preventScroll:true});
    }
    if (data.color) {
      selected.color = data.color;
      render(selected.name + " · " + data.color);
    }
    switch (data.action) {
      case "close": return dialog.close();
      case "reset": return reset();
      case "move": return move();
      case "undo": return undo();
      case "trash":
        removed.push({file:selected, pane:selected.pane});
        selected.pane = -1;
        render(selected.name + " moved to Trash");
        find('[data-action="undo"]').focus();
    }
  });
  dialog.addEventListener("keydown", event => {
    if (mode !== "trash") return;
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "z") {
      event.preventDefault();
      undo();
    } else if (event.key === "Delete" && selected) find('[data-action="trash"]').click();
  });
  let dragged;
  work.addEventListener("dragstart", event => {
    const item = event.target.closest("[data-file]");
    if (mode !== "split" || !item) return event.preventDefault();
    dragged = files[item.dataset.file];
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("text/plain", dragged.name);
  });
  work.addEventListener("dragend", () => { dragged = null; });
  work.addEventListener("dragover", event => {
    if (dragged && event.target.closest("[data-pane]")) event.preventDefault();
  });
  work.addEventListener("drop", event => {
    event.preventDefault();
    const pane = event.target.closest("[data-pane]");
    if (dragged && pane && Number(pane.dataset.pane) !== dragged.pane) {
      selected = dragged;
      move();
    }
    dragged = null;
  });
  window.tryOdyssey = key => {
    mode = Object.hasOwn(workflows, key) ? key : "split";
    reset();
    dialog.showModal();
    (find("input") || find('[data-mode="' + mode + '"]')).focus();
  };
})();
