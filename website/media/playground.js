// The whole sample library lives in this page. Navigation and edits never touch disk.
(() => {
  "use strict";
  const root = document.querySelector("#playground");
  const find = selector => root.querySelector(selector);
  const icons = {
    back:"M20 12H4m7-7-7 7 7 7", next:"M4 12h16m-7-7 7 7-7 7", up:"M12 20V4m-7 7 7-7 7 7",
    sidebar:"M5 3h14q3 0 3 3v12q0 3-3 3H5q-3 0-3-3V6q0-3 3-3ZM9 3v18M5 8h1m-1 4h1",
    grid:"M4 3h5v6H3V4zM15 3h5l1 1v5h-6zM3 15h6v6H4l-1-1zM15 15h6v5l-1 1h-5z",
    list:"M3 5h1m4 0h13M3 12h1m4 0h13M3 19h1m4 0h13",
    split:"M4 4h16q2 0 2 2v12q0 2-2 2H4q-2 0-2-2V6q0-2 2-2ZM12 4v16",
    filter:"M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0Zm-2 5 6 6",
    preview:"M2 12Q12-3 22 12 12 27 2 12ZM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0",
    color:"M12 3a9 9 0 1 0 0 18q3 0 2-3t3-3q5 0 4-5a9 9 0 0 0-9-7ZM7 11h.5M10 7h.5M15 8h.5M17 11h.5",
    trash:"M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4 0v-7",
    undo:"M9 4 3 10l6 6M4 10h10q7 0 7 7v2", reset:"M3 4v6h6M3 10a9 9 0 1 1 1 7",
    new:"M12 19H4q-2 0-2-2V6q0-2 2-2h5l3 3h8q2 0 2 2v3M2 10h20M18 14v8m-4-4h8",
    rename:"M4 16 17 3l4 4L8 20l-5 1zM14 6l4 4", close:"M5 5l14 14M5 19 19 5",
    open:"M5 19 19 5M6 5h13v13", more:"M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0M7.5 12H8m4 0h.5m4 0h.5",
    theme:"M19 16A9 9 0 0 1 8 4a9 9 0 1 0 11 12Z",check:"M4 12l5 5L20 6",
    folder:"M2 6q0-2 2-2h5l3 3h8q2 0 2 2v9q0 2-2 2H4q-2 0-2-2ZM2 10h20",
    Star:"m12 2 3 6.5 7 1-5 5 .9 7-5.9-3.4-6 3.4 1-7-5-5 7-1z",
    Heart:"M12 21 4 13C-3 6 7 0 12 7 17 0 27 6 20 13Z",
    Work:"M4 6h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V8q0-2 2-2ZM9 6V3h6v3M2 11q10 3 20 0M12 12v3",
    Home:"m2 11 10-9 10 9M5 9v12h5v-7h4v7h5V9",
    Music:"M9 17V6l11-3v12M9 10l11-3M9 17a3 2.5 0 1 1-6 0 3 2.5 0 1 1 6 0M20 15a3 2.5 0 1 1-6 0 3 2.5 0 1 1 6 0",
    Photos:"M4 4h16q2 0 2 2v12q0 2-2 2H4q-2 0-2-2V6q0-2 2-2ZM2 18l6-5 3 2 5-5 6 6M10 9a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
    Code:"m7 6-5 6 5 6M17 6l5 6-5 6M14 3l-4 18",
    Book:"M2 4q5-2 10 1 5-3 10-1v15q-5-2-10 1-5-3-10-1ZM12 5v15",
    Cloud:"M7 19a5 5 0 0 1-1-10 6 6 0 0 1 12 1 4.5 4.5 0 0 1 0 9Z"
  };
  const colors = {Blue:"#299ef5",Teal:"#12afab",Green:"#3eb968",Yellow:"#f2bc21",Orange:"#f78521",
    Red:"#ef5353",Pink:"#eb599c",Purple:"#9965e5",Graphite:"#758094",Burgundy:"#ad1847"};
  const symbols = ["None","Star","Heart","Work","Home","Music","Photos","Code","Book","Cloud"];
  const icon = key => `<svg aria-hidden="true" viewBox="0 0 24 24"><path d="${icons[key]}"/></svg>`;
  const escape = text => text.replaceAll("&","&amp;").replaceAll("<","&lt;").replaceAll(">","&gt;").replaceAll('"',"&quot;");
  const tool = (action,label,key=action) =>
    `<button type="button" data-action="${action}" aria-label="${label}" title="${label}">${icon(key)}</button>`;
  const group = (name,html) => `<div class="pg-group" role="group" aria-label="${name}">${html}</div>`;
  const itemsLabel = n => `${n} item${n === 1 ? "" : "s"}`;
  const hint = () => compact.matches ? "Tap to select a folder. Tap it again to open it." : "Double-click a folder to open it. Right-click to customize it.";
  const compact = matchMedia("(max-width: 760px)");

  root.innerHTML = `
    <div class="pg-tools">
      <span class="pg-indicator">Sample files</span>
      <label>${icon("theme")}<select aria-label="Appearance"><option>Light</option><option>Dark</option><option>Burgundy Lightning</option></select></label>
      <button data-action="reset">${icon("reset")}Reset</button>
    </div>
    <div class="pg-frame">
      <div class="pg-bar">
        <div class="pg-brand"><span aria-hidden="true"><i></i><i></i><i></i></span>${tool("sidebar","Toggle sidebar")}</div>
        ${group("Navigation",tool("back","Back")+tool("next","Forward"))}
        <b id="pg-title"></b>
        ${group("View",tool("grid","Icon view")+tool("list","List view")+tool("split","Split view"))}
        ${tool("new","New folder") + tool("color","Customize folder") + tool("preview","Preview") + tool("more","More actions") + tool("filter","Filter by name")}
      </div>
      <div class="pg-shell">
        <div class="pg-sidebar" role="group" aria-label="Sample locations"></div>
        <div class="pg-main">
          <div class="pg-search" hidden>${icon("filter")}<input type="search" aria-label="Filter sample files" placeholder="Filter by name" autocomplete="off">${tool("clear","Close filter","close")}</div>
          <div class="pg-work"></div>
          <div class="pg-foot">
            ${tool("up","Enclosing folder")}
            <div class="pg-crumbs"></div>
            ${tool("rename","Rename") + tool("move","Move to other pane","next") + tool("trash","Move to Trash") + tool("undo","Undo")}
            <input type="range" min="44" max="104" step="4" aria-label="Icon size">
          </div>
          <div class="pg-status" role="status"></div>
        </div>
      </div>
      <div class="pg-menu" role="group" aria-label="File actions" hidden></div>
    </div>
    <p id="pg-hint"></p>
    <dialog class="pg-editor" aria-labelledby="pg-edit-title"><form></form></dialog>`;

  const frame = find(".pg-frame");
  const sidebar = find(".pg-sidebar");
  const work = find(".pg-work");
  const query = find("input[type=search]");
  const zoom = find("input[type=range]");
  const theme = find("select");
  const editor = find("dialog");
  const form = find("form");
  const menu = find(".pg-menu");
  const button = action => find(`[data-action="${action}"]`);
  let files, studio, trash, albums, photos, panes, active, selected, undoStack, view, preview, drag, serial;
  const current = () => panes[active];
  const path = () => current().folder;
  const children = id => Object.values(files).filter(f => f.parent === id);
  const visible = (folder,index) => children(folder).filter(f => index !== active ||
    f.name.toLowerCase().includes(query.value.trim().toLowerCase()));
  const pane = folder => ({folder,back:[],forward:[]});
  function reset() {
    files = {};
    serial = 0;
    function add(name,parent,color="Blue",symbol="None",data={}) {
      const id = String(++serial);
      files[id] = {id,name,parent,color,symbol,...data};
      return id;
    }
    const note = (name,parent,text) => add(name,parent,null,null,{text});
    studio = add("Studio",null);
    trash = add("Trash",null,"Graphite");
    albums = add("Albums",studio,"Yellow","Star");
    add("Art direction",studio);
    add("Brand",studio,"Pink","Work");
    add("Campaigns",studio);
    add("Commissions",studio);
    add("Design",studio,"Blue","Heart");
    add("Exports",studio);
    add("Favorites",studio,"Red","Heart");
    const notes = add("Field notes",studio,"Blue","Book");
    add("Illustrations",studio);
    add("Inspiration",studio);
    add("Letters",studio);
    add("Logos",studio);
    add("Music",studio,"Purple","Music");
    photos = add("Photos",studio,"Teal","Photos");
    add("Portfolio",studio);
    const projects = add("Projects",studio,"Blue","Work");
    add("Recordings",studio);
    add("Portraits",albums);
    add("Moon shots",albums,"Purple","Photos");
    note("Moonrise.txt",albums,"Moonrise\n\nMeet at the overlook before sunset. Bring the tripod and a warm coat.");
    add("Mountains.webp",photos,null,null,{photo:"mountains.webp"});
    add("Cover.jpg",photos,null,null,{photo:"cover.jpg"});
    note("Locations.txt",photos,"Location notes\n\nFollow the trail past the lake to the first lookout.");
    note("Trail journal.txt",notes,"Studio journal\n\nThe rain cleared by five. We stayed for the blue hour.");
    note("Brief.txt",projects,"Odyssey\n\nA visual guide to the mountains, from first light to moonrise.");
    panes = [pane(studio)];
    active = 0; selected = null; view = "grid"; preview = false; drag = null;
    undoStack = [];
    theme.value = "Light"; zoom.value = 84;
    root.dataset.theme = theme.value;
    sidebar.hidden = compact.matches;
    clearFilter();
    find("#pg-hint").textContent = hint();
    render();
  }
  function ancestors(id) {
    const result = [];
    while (id) { result.unshift(id); id = files[id].parent; }
    return result;
  }
  function clearFilter() {
    query.value = "";
    find(".pg-search").hidden = true;
  }
  function navigate(id, direction) {
    const p = current();
    if (id !== p.folder) {
      if (direction === "back") p.forward.push(p.folder);
      else {
        p.back.push(p.folder);
        if (!direction) p.forward.length = 0;
      }
      p.folder = id;
    }
    if (compact.matches) sidebar.hidden = true;
    selected = null;
    clearFilter();
    render();
    find(".pg-pane.active .pg-items").focus({preventScroll:true});
  }
  function thumbnail(f) {
    if (f.color) return `<span class="pg-folder" style="--folder:${colors[f.color]}"><i></i>${f.symbol==="None"?"":icon(f.symbol)}</span>`;
    if (f.photo) return `<img loading="lazy" src="media/${f.photo}" alt="">`;
    return '<span class="pg-page">TXT</span>';
  }
  function entry(f) {
    const sub = f.color ? itemsLabel(children(f.id).length) : f.photo ? "Image" : "Text document";
    return `<button data-file="${f.id}" aria-pressed="${selected===f}" draggable="true">
      ${thumbnail(f)}<span>${escape(f.name)}</span><small>${sub}</small></button>`;
  }
  function drawPreview() {
    const panel = find(".pg-preview");
    panel.hidden = !preview;
    if (!preview) return;
    const f = selected;
    panel.innerHTML = tool("hide","Close preview","close") + (f
      ? `${thumbnail(f)}<b>${escape(f.name)}</b><span>${escape(f.text || (f.color ? children(f.id).map(child => child.name).join("\n") || "Empty folder" : "Image"))}</span>`
      : "Select an item to preview");
  }
  function update(message) {
    const p = current();
    for (const el of work.querySelectorAll("[data-file]")) {
      el.setAttribute("aria-pressed",el.dataset.file === selected?.id && Number(el.closest("[data-pane]").dataset.pane)===active);
    }
    button("back").disabled = !p.back.length;
    button("next").disabled = !p.forward.length;
    button("up").disabled = !files[p.folder].parent;
    button("new").disabled = p.folder===trash;
    button("rename").disabled = !selected || p.folder===trash;
    button("trash").disabled = !selected || p.folder===trash;
    button("undo").disabled = !undoStack.length;
    button("color").disabled = !selected?.color || p.folder===trash;
    button("move").hidden = panes.length===1;
    const destination = panes[1-active]?.folder;
    button("move").disabled = !selected || !destination || selected.parent===destination ||
      ancestors(destination).includes(selected.id);
    button("move").innerHTML = icon(compact.matches ? "up" : active ? "back" : "next");
    button("move").style.transform = compact.matches && !active ? "rotate(180deg)" : "";
    for (const [action,on] of Object.entries({sidebar:!sidebar.hidden,grid:view==="grid",list:view==="list",split:panes.length>1,preview,filter:!find(".pg-search").hidden})) {
      button(action).setAttribute("aria-pressed",on);
    }
    find(".pg-status").textContent = message || (selected ? selected.name + " selected" : itemsLabel(visible(p.folder,active).length));
    drawPreview();
  }
  function render(message) {
    menu.hidden = true;
    const id = path();
    const f = files[id];
    if (selected && !visible(id,active).includes(selected)) selected = null;
    find("#pg-title").textContent = f.name;
    frame.style.setProperty("--zoom",zoom.value+"px");
    frame.dataset.view = view;
    const place = (x,key) => `<button data-place="${x.id}" aria-pressed="${x.id===id}">${icon(key)}<span>${escape(x.name)}</span></button>`;
    sidebar.innerHTML = `<small>Favorites</small>${place(files[studio],"Home")}
      ${children(studio).filter(x=>x.color && x.symbol!=="None").slice(0,7).map(x=>place(x,x.symbol)).join("")}
      <small>Locations</small>${place(files[trash],"trash")}`;
    find(".pg-crumbs").innerHTML = ancestors(id).map(x=>`<button data-place="${x}">${escape(files[x].name)}</button>`).join(" › ");
    work.innerHTML = panes.map((p,i)=>{
      const items = visible(p.folder,i);
      return `<div data-pane="${i}" aria-label="${escape(files[p.folder].name)}" role="group" class="pg-pane ${i===active?"active":""}">
        ${panes.length===2?`<button class="pg-location" data-activate="${i}">${icon("folder")}${escape(files[p.folder].name)}</button>`:""}
        <div class="pg-items" tabindex="0">${items.map(entry).join("") || `<span>${children(p.folder).length?"No matches":p.folder===trash?"Trash is empty":"Empty folder"}</span>`}</div>
      </div>`;
    }).join("") + '<div class="pg-preview" hidden></div>';
    update(message);
  }

  function checkpoint() {
    undoStack.push(structuredClone({files,panes,active}));
    if (undoStack.length>24) undoStack.shift();
  }
  function changeParent(f,folder) {
    if (!f || folder===f.parent) return update("Choose a different destination.");
    if (ancestors(folder).includes(f.id)) return update("A folder can’t contain itself.");
    if (folder!==trash && children(folder).some(x=>x.name===f.name)) return update("That name is already in use.");
    if (folder===trash) {
      const inside = id=>ancestors(id).includes(f.id);
      if (panes.some(p=>inside(p.folder))) return update("Close the other view of this folder first.");
    }
    checkpoint();
    if (folder===trash) {
      f.from=f.parent;
      for (const p of panes) for (const k of ["back","forward"]) {
        p[k]=p[k].filter(id=>!ancestors(id).includes(f.id));
      }
    }
    f.parent=folder;
    selected=null;
    render(f.name+" moved to "+files[folder].name+" · Undo available");
  }
  function undo() {
    if (!undoStack.length) return;
    ({files,panes,active}=undoStack.pop());
    selected=null;
    clearFilter();
    render("Last change undone");
  }
  function editorFor(action) {
    const color = action==="color";
    const adding = action==="new";
    if (button(action).disabled) return;
    const draft = adding ? {name:"Untitled folder",symbol:"None",color:"Blue",parent:path()} : {...selected};
    const title = color ? "Customize folder" : adding ? "New folder" : "Rename";
    form.innerHTML = `<h3 id="pg-edit-title">${title}</h3>` +
      (color ? `<div class="pg-sample"></div><strong>${escape(draft.name)}</strong>
        <fieldset><legend>Folder color</legend>${Object.entries(colors).map(([name,hex])=>
          `<button type="button" data-color="${name}" aria-label="${name}" title="${name}" style="--swatch:${hex}">${icon("check")}</button>`).join("")}</fieldset>
        <fieldset><legend>Symbol</legend>${symbols.map(key=>`<button type="button" title="${key}" aria-label="${key}" data-symbol="${key}">${icon(key==="None"?"close":key)}</button>`).join("")}</fieldset>` :
        `<label>Name<input name="filename" required maxlength="64" value="${escape(draft.name)}"></label>`) +
      `<div class="pg-commit"><button type="button" data-action="cancel">Cancel</button><button type="submit">${color?"Apply":adding?"Create":"Rename"}</button></div>`;
    function sample() {
      find(".pg-sample").innerHTML=thumbnail(draft);
      for (const node of form.querySelectorAll("[data-color],[data-symbol]")) {
        node.setAttribute("aria-pressed",node.dataset.color===draft.color || node.dataset.symbol===draft.symbol);
      }
    }
    if (color) sample();
    form.onclick = event => {
      const data = event.target.closest("button")?.dataset;
      if (data?.color) draft.color=data.color;
      if (data?.symbol) draft.symbol=data.symbol;
      if (color) sample();
    };
    const input=form.elements.filename;
    if (input) input.oninput=()=>input.setCustomValidity("");
    form.onsubmit = event => {
      event.preventDefault();
      if (input) {
        const name=input.value.trim();
        const clash=children(draft.parent).some(x=>x.id!==draft.id && x.name===name);
        if (!name || name==="." || name===".." || name.includes("/") || clash) {
          input.setCustomValidity(clash?"This name is in use.":"Enter a valid file name.");
          input.reportValidity();
          return;
        }
        draft.name=name;
      }
      checkpoint();
      if (adding) draft.id=String(++serial);
      selected=files[draft.id]=draft;
      editor.close();
      clearFilter();
      render(draft.name+(adding?" created":color?" customized":" renamed"));
      const item=find(`.active [data-file="${draft.id}"]`);
      item.focus({preventScroll:true});
      item.scrollIntoView({block:"nearest"});
    };
    editor.showModal();
    input?.select();
  }
  function openItem() {
    if (!selected) return;
    if (selected.color && path()!==trash) navigate(selected.id);
    else {preview=true; update();}
  }
  function more(anchor) {
    const actions = {open:"Open",new:"New folder",rename:"Rename",color:"Customize folder…",preview:"Preview",
      move:"Move to other pane",trash:"Move to Trash",restore:"Restore",undo:"Undo"};
    const available = name => {
      if (name==="open") return !!selected;
      if (name==="restore") return selected && path()===trash;
      return !button(name).hidden && !button(name).disabled;
    };
    menu.innerHTML=Object.entries(actions).filter(([key])=>available(key)).map(([key,text])=>
      `<button data-action="${key}">${icon(key==="restore"?"undo":key)}${text}</button>`).join("");
    if (!menu.firstElementChild) return;
    menu.hidden=false;
    const rect=frame.getBoundingClientRect();
    menu.style.left=Math.max(6,Math.min(anchor.left-rect.left,rect.width-menu.offsetWidth-8))+"px";
    menu.style.top=Math.max(6,Math.min(anchor.bottom-rect.top,rect.height-menu.offsetHeight-8))+"px";
    menu.firstElementChild.focus({preventScroll:true});
  }
  function activate(index) {
    if (active===index) return;
    active=index; selected=null; clearFilter(); render();
  }
  function split() {
    const folder=selected?.color && path()!==trash ? selected.id : path();
    if (panes.length===1) panes.push(pane(folder));
    else { panes=[current()]; active=0; }
    render();
  }
  function run(action) {
    if (button(action)?.disabled) return;
    switch (action) {
      case "reset":return reset();
      case "open":return openItem();
      case "sidebar":sidebar.hidden=!sidebar.hidden; return update();
      case "back":case "next":return navigate(current()[action==="back"?"back":"forward"].pop(),action);
      case "up":return navigate(files[path()].parent);
      case "grid":case "list":view=action;return render();
      case "split":return split();
      case "preview":case "hide":preview=!preview;return update();
      case "filter":
        if (!find(".pg-search").hidden) return run("clear");
        find(".pg-search").hidden=false;query.focus({preventScroll:true});return update();
      case "clear":clearFilter();render();button("filter").focus({preventScroll:true});return;
      case "new":case "rename":case "color":return editorFor(action);
      case "cancel":return editor.close();
      case "trash":return changeParent(selected,trash);
      case "restore":return changeParent(selected,ancestors(selected.from).includes(trash)?studio:selected.from);
      case "move":return changeParent(selected,panes[1-active].folder);
      case "undo":return undo();
      case "more":return more(button("more").getBoundingClientRect());
    }
  }
  root.addEventListener("click",event=>{
    const node=event.target.closest("button");
    if (!node) return;
    const data=node.dataset;
    menu.hidden=true;
    if (data.action) return run(data.action);
    if (data.place) return navigate(data.place);
    if (data.activate) return activate(+data.activate);
    if (data.file) {
      const file=files[data.file];
      const paneIndex=+node.closest("[data-pane]").dataset.pane;
      const open=selected===file && paneIndex===active && (event.detail>=2 || event.detail===0 || compact.matches);
      activate(paneIndex);
      selected=file;
      update();
      if (open) openItem();
    }
  });
  work.addEventListener("contextmenu",event=>{
    const item=event.target.closest("[data-file]");
    if (!item) return;
    event.preventDefault();
    activate(+item.closest("[data-pane]").dataset.pane);
    selected=files[item.dataset.file];
    update();
    more({left:event.clientX,bottom:event.clientY});
  });
  document.addEventListener("pointerdown",event=>{
    if (!menu.hidden && !menu.contains(event.target)) menu.hidden=true;
    if (compact.matches && !sidebar.hidden && !sidebar.contains(event.target) && !button("sidebar").contains(event.target)) sidebar.hidden=true;
  });
  root.addEventListener("keydown",event=>{
    if (editor.open) return;
    if (event.key==="Escape") {
      if (!menu.hidden) {menu.hidden=true;button("more").focus();}
      else if (!find(".pg-search").hidden) run("clear");
      else if (preview) run("hide");
      else if (compact.matches) sidebar.hidden=true;
      return;
    }
    if (event.target.matches("input,select")) return;
    const key=event.key;
    const focusedPane=event.target.closest("[data-pane]");
    if (focusedPane && event.target.closest(".pg-items") && key.startsWith("Arrow")) {
      event.preventDefault();
      const focused=event.target.dataset.file;
      activate(+focusedPane.dataset.pane);
      const items=Array.from(find(".pg-pane.active").querySelectorAll("[data-file]"));
      if (!items.length) return;
      const columns=items.filter(x=>x.offsetTop===items[0].offsetTop).length;
      const delta={ArrowRight:1,ArrowLeft:-1,ArrowUp:-columns,ArrowDown:columns}[key];
      const index=items.findIndex(item=>item.dataset.file===focused);
      const item=items[Math.max(0,Math.min(items.length-1,index<0?0:index+delta))];
      selected=files[item.dataset.file]; update();item.focus();return;
    }
    const action = (event.ctrlKey || event.metaKey) ?
      ({z:"undo",f:"filter",N:"new",Enter:"split"}[key]) :
      (event.altKey && key==="p" ? "preview" : ({F2:"rename",F3:"split",Delete:"trash"}[key]));
    if (action) {
      event.preventDefault();
      if (focusedPane && event.target.dataset.file) {
        activate(+focusedPane.dataset.pane);
        selected=files[event.target.dataset.file];
        update();
      }
      run(action);
    }
  });
  work.addEventListener("dragstart",event=>{
    const node=event.target.closest("[data-file]");
    if (!node) return event.preventDefault();
    drag=files[node.dataset.file];
    event.dataTransfer.effectAllowed="move";
    event.dataTransfer.setData("text/plain",drag.name);
  });
  work.addEventListener("dragend",()=>drag=null);
  work.addEventListener("dragover",event=>{
    if (drag && event.target.closest("[data-pane]")) event.preventDefault();
  });
  work.addEventListener("drop",event=>{
    event.preventDefault();
    const target=event.target.closest("[data-pane]");
    const folder=files[event.target.closest("[data-file]")?.dataset.file];
    if (drag && target) {
      const id=panes[+target.dataset.pane].folder;
      changeParent(drag,folder?.color && id!==trash && id===drag.parent ? folder.id : id);
    }
    drag=null;
  });
  query.oninput=()=>render();
  theme.onchange=()=>root.dataset.theme=theme.value;
  zoom.oninput=()=>{
    if (view!=="grid") {view="grid";render();}
    frame.style.setProperty("--zoom",zoom.value+"px");
    zoom.title=zoom.value+" px";
  };
  compact.addEventListener("change",()=>{sidebar.hidden=compact.matches;update();});
  reset();

  // Teaser links change the view, preserving the visitor's sample edits.
  document.querySelector("#features").addEventListener("click",event=>{
    const action=event.target.closest("[data-try]")?.dataset.try;
    if (!action) return;
    const available=id=>!ancestors(id).includes(trash);
    const gallery=available(photos)?photos:studio;
    const collection=available(albums)?albums:children(studio).find(f=>f.color)?.id || studio;
    const start={preview:gallery,filter:collection,trash:gallery}[action] || studio;
    panes=[pane(start)];active=0;selected=null;preview=false;view="grid";clearFilter();
    sidebar.hidden=compact.matches;
    const tips={
      color:"Select a folder, then use the palette to choose its color and symbol.",
      theme:"Use the appearance menu above the toolbar to switch themes.",
      layout:"Use the slider at the bottom right to change icon size. Choose List view to see item counts.",
      split:"Drag an item across or select it and use the arrow in the bottom bar.",
      filter:"Type part of a filename to filter this folder. Clear the field to show all files.",
      preview:"Select a photo or text file to update the preview.",
      organize:"Create a folder with the + button, then select it and use the pencil to rename it.",
      trash:"Select an item, move it to Trash, then use Undo to bring it back."
    };
    find("#pg-hint").textContent=tips[action];
    if (action==="split") panes.push(pane(collection));
    if (action==="preview") preview=true;
    const items=children(start);
    if (action==="color") selected=items.find(f=>f.id===albums) || items.find(f=>f.color);
    if (action==="preview" || action==="trash") selected=items[0];
    if (action==="split") selected=items.find(f=>!ancestors(collection).includes(f.id));
    if (action==="theme") {theme.value=theme.value==="Light"?"Dark":"Light";theme.onchange();}
    if (action==="layout") view="list";
    render();
    root.scrollIntoView({block:"center",behavior:"instant"});
    const focus={theme,layout:zoom,trash:button("trash"),split:button("move")}[action];
    (focus && !focus.disabled?focus:root).focus({preventScroll:true});
    if (action==="filter") run("filter");
    if (action==="organize") run("new");
    if (action==="color" && selected) run("color");
  });
})();
