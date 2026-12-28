// Match only platform information voluntarily exposed by the browser.
export function platformFor(ua, os) {
  const value = ua + " " + os;
  if (/Android|iPhone|iPad|iPod|CrOS|Macintosh|ARM|aarch64|i[3-6]86|riscv|ppc64/i.test(value)) return "";
  if (/Windows|Win64|Win32/i.test(value)) return "windows";
  if (!/Linux|Fedora|Ubuntu|Debian|Arch|Mint/i.test(value)) return "";
  if (/\bArch(?:[ -]?Linux)?\b/i.test(value)) return "arch";
  for (const [id,pattern,version] of [
    ["mint", /Linux[ -]?Mint(?:[ /-](\d+))?/i, "22"],
    ["fedora", /Fedora(?: Linux)?(?:[ /-](\d+))?/i, "44"],
    ["ubuntu", /Ubuntu(?:[ /-](\d+\.\d+))?/i, "24.04"],
    ["debian", /Debian(?:[ /-](\d+))?/i, "13"]
  ]) {
    const match = value.match(pattern);
    if (match) return !match[1] || match[1] === version ? id : "linux";
  }
  return "linux";
}

// A portable executable is always an explicit choice, including before Store launch.
export function windowsQuickLink(store) {
  return store?.href || "#downloads";
}

// Cards after the default are newest first. Keep each download with its own
// release metadata, even when the default has only source for Linux.
export function packageChoices(cards, linuxOnly=false) {
  const [latest] = cards;
  const packages = new Map();
  let source;
  for (const card of cards) {
    if (card.dataset.channel !== latest.dataset.channel ||
        Number(card.dataset.published) > Number(latest.dataset.published)) continue;
    for (const row of card.querySelectorAll(".package")) {
      const id = row.dataset.platform;
      if (id === "source") {
        if (card === latest) source = {row,card};
        continue;
      }
      if (id === "windows" && (linuxOnly || card !== latest)) continue;
      if (!packages.has(id)) packages.set(id, {row,card});
    }
  }
  if (source) packages.set("source", source);
  return [...packages.values()];
}

if (typeof document !== "undefined") (() => {
  "use strict";
  const find = s => document.querySelector(s);
  const published = find("#published");
  const latest = published.firstElementChild;
  const cards = [latest, ...find("#history").content.children];
  const version = find("#version");
  const heading = find("#release-title");
  const status = find("#status");
  const warning = find("#warning");
  const installHelp = find('[data-doc="Installation help"]');
  const windowsInfo = find("#windows-info");
  const store = find("#store-installer a");
  const reader = find("#reader");
  const body = find("#reader-body");
  const context = card => card.dataset.channel + " " + card.dataset.tag;
  const platform = platformFor(navigator.userAgent, navigator.userAgentData?.platform || navigator.platform);
  const quick = find("#quick");
  const pick = find("#choose");
  const recommended = platform && latest.querySelector(`[data-platform="${platform}"]`);
  const linuxChoices = packageChoices(cards,true);
  const linuxBuild = linuxChoices.find(({row}) => row.dataset.platform !== "source")?.card;
  const linuxVisitor = platform && platform !== "windows";
  const linuxLink = find("#linux-packages");
  const labels = {windows:"Windows", arch:"Arch Linux", fedora:"Fedora", mint:"Linux Mint",
    debian:"Debian", ubuntu:"Ubuntu", linux:"Linux"};

  function showChannel(channel) {
    const list = cards.filter(card => card.dataset.channel === channel);
    find("#testing").setAttribute("aria-pressed", channel === "Preview");
    find("#stable").setAttribute("aria-pressed", channel === "Stable");
    warning.hidden = channel !== "Preview";
    version.hidden = !list.length;
    installHelp.hidden = !list.length;
    windowsInfo.hidden = true;
    linuxLink.hidden = true;
    heading.hidden = !!list.length;
    status.replaceChildren();
    if (!list.length) {
      heading.textContent = channel + " releases";
      published.replaceChildren();
      status.textContent = "No " + channel.toLowerCase() + " release is available yet.";
      const other = document.createElement("button");
      other.className = "pill small";
      other.textContent = "View " + latest.dataset.channel.toLowerCase() + " builds";
      other.onclick = () => { showChannel(latest.dataset.channel); version.focus(); };
      published.append(other);
      return;
    }
    version.replaceChildren(...list.map(card => new Option(context(card), card.dataset.tag)));
    function select() {
      const card = list[version.selectedIndex];
      published.replaceChildren(card);
      windowsInfo.hidden = !card.querySelector('[data-platform="windows"]');
      linuxLink.hidden = card !== latest || !linuxChoices.some(choice => choice.card !== latest);
      heading.textContent = context(card);
    }
    version.onchange = select;
    select();
  }
  find(".switch").hidden = false;
  find("#stable").onclick = () => showChannel("Stable");
  find("#testing").onclick = () => showChannel("Preview");
  showChannel(latest.dataset.channel);
  const refresh = find("#refresh");
  refresh.hidden = false;
  refresh.onclick = async () => {
    refresh.disabled = true;
    status.textContent = "Checking for downloads…";
    try {
      const response = await fetch("versions.json", {cache:"no-store"});
      if (!response.ok) throw Error();
      const tags = await response.json();
      if (JSON.stringify(tags) !== JSON.stringify(cards.map(card => card.dataset.tag))) {
        location.reload();
        return;
      }
      status.textContent = version.hidden ? heading.textContent + " are not available yet." : "The version list is up to date.";
    } catch {
      status.textContent = "Couldn’t check for updates. Try again later.";
    } finally {
      refresh.disabled = false;
    }
  };

  let pending;
  function openReader(title, subtitle) {
    pending?.abort();
    find("#reader-title").textContent = title;
    find("#reader-context").textContent = subtitle;
    body.replaceChildren();
    reader.showModal();
    body.scrollTop = 0;
    find("#demo").pause();
  }
  reader.onclose = () => { pending?.abort(); syncDemo(); };
  find("#dismiss").onclick = () => reader.close();
  reader.onclick = event => {
    if (event.target !== reader) return;
    const r = reader.getBoundingClientRect();
    if (event.clientX < r.left || event.clientX > r.right || event.clientY < r.top || event.clientY > r.bottom) reader.close();
  };

  function add(tag, text, parent = body) {
    const node = document.createElement(tag);
    node.textContent = text;
    parent.append(node);
    return node;
  }
  function choosePlatform(linuxOnly) {
    const choices = linuxOnly ? linuxChoices : packageChoices(cards);
    const releases = new Set(choices.map(choice => choice.card));
    const mixed = releases.size > 1;
    const subtitle = mixed ? latest.dataset.channel : context(choices[0]?.card ?? latest);
    openReader(linuxOnly ? "Choose your Linux distribution" : "Choose your platform", subtitle + " · x86-64");
    if (store && !linuxOnly) {
      const choice = store.cloneNode(true);
      choice.className = "platform-choice";
      body.append(choice);
    }
    if (linuxOnly && !linuxBuild) {
      add("p", "No prebuilt Linux package is available for this release channel.");
    } else if (linuxBuild && linuxBuild !== latest) {
      add("p", latest.dataset.tag + " has no prebuilt Linux packages. Choose an earlier build below or compile the latest source.");
    } else if (latest.dataset.channel === "Preview") {
      add("p", "Use preview builds with copies of your files.");
    }
    for (const {row,card} of choices) {
      const choice = row.querySelector("a").cloneNode(false);
      choice.className = "platform-choice";
      const name = row.querySelector("strong").textContent;
      const label = name + (mixed ? " · " + card.dataset.tag : "");
      add("strong", label, choice);
      const kind = row.querySelector("a").textContent.replace(/^Download /, "");
      choice.setAttribute("aria-label", "Download " + label + " " + kind);
      add("span", kind + (row.dataset.platform === "windows" ? " · SmartScreen may warn" : "") + " ↓", choice);
      body.append(choice);
    }
    for (const card of releases) {
      const hashes = card.querySelector('a[href$="/checksums.txt"]');
      if (!hashes) continue;
      const link = add("a", "SHA-256 checksums · " + card.dataset.tag, add("p",""));
      link.className = "text-action";
      link.href = hashes.getAttribute("href");
      link.dataset.doc = link.textContent;
    }
  }
  linuxLink.onclick = () => choosePlatform(true);
  quick.querySelector("span").textContent = recommended || linuxVisitor ?
    "Download for " + labels[platform] : "Download Odyssey";
  if (platform === "windows" && (store || recommended)) {
    quick.href = windowsQuickLink(store);
    quick.querySelector("span").textContent = store ? store.textContent : "Windows downloads";
    find(".quick-info span").textContent = store ? "Odyssey Files · Windows x64" : "Portable EXE · SmartScreen may show a warning";
  } else if (recommended) {
    quick.href = recommended.querySelector("a").href;
    find(".quick-info span").textContent = context(latest) + " · " + recommended.querySelector("strong").textContent;
  } else {
    quick.setAttribute("aria-haspopup", "dialog");
    if (linuxVisitor && linuxBuild) find(".quick-info span").textContent = context(linuxBuild) + " · x86-64";
    quick.onclick = event => { event.preventDefault(); choosePlatform(linuxVisitor); };
  }
  pick.hidden = !recommended && !linuxVisitor;
  pick.onclick = () => choosePlatform(false);

  function installation(card) {
    add("p", "Open your download folder and use only the instructions for your package. Finish transfers and back up your settings before switching versions.");
    const commands = {fedora:"sudo dnf install", arch:"sudo pacman -U", mint:"sudo apt install",
      ubuntu:"sudo apt install", debian:"sudo apt install", flatpak:"flatpak install --user --bundle"};
    const rows = Array.from(card.querySelectorAll(".package"));
    rows.sort((a,b) => Number(b.dataset.platform === platform) - Number(a.dataset.platform === platform));
    for (const row of rows) {
      const id = row.dataset.platform;
      const file = row.querySelector("a").pathname.split("/").pop();
      add("h3", row.querySelector("strong").textContent);
      if (commands[id]) {
        add("pre", commands[id] + " ./" + file);
        if (id === "flatpak") add("p", "The Flatpak requires the GNOME 50 runtime and requests access to your home folder and GVfs.");
      } else if (id === "windows") {
        add("p", "Open " + file + " as a regular user. This is a portable app. Close it and delete the EXE to uninstall.");
      } else if (id === "source") {
        add("p", "Extract the source archive. In the extracted folder, install the build prerequisites and run Cargo.");
        add("pre", "cargo run --release --locked");
      }
    }
  }

  // Render the Markdown subset used by the release and guide documents. Never
  // inject HTML or follow URLs embedded in remote release text.
  function inline(parent, text) {
    text = text.replace(/\[([^\]]+)\]\([^)]+\)/g, "$1");
    for (const part of text.split(/(`[^`]+`|\*\*[^*]+\*\*)/g)) {
      if (part.startsWith("`") && part.endsWith("`")) add("code", part.slice(1,-1), parent);
      else if (part.startsWith("**") && part.endsWith("**")) add("strong", part.slice(2,-2), parent);
      else parent.append(part);
    }
  }
  function markdown(text) {
    let table, list, code;
    for (const line of text.split(/\r?\n/)) {
      if (line.startsWith("```")) { code = code ? null : add("pre",""); continue; }
      if (code) { code.append(line + "\n"); continue; }
      if (!line.startsWith("|")) table = null;
      if (!line.startsWith("- ")) list = null;
      if (!line.trim() || line.startsWith("![") || line.startsWith("> [!") || /^\[.+\]\(.+\) · \[/.test(line)) continue;
      if (line.startsWith("|")) {
        if (/^\|[\s|:-]+$/.test(line)) continue;
        const type = table ? "td" : "th";
        table ||= add("table","");
        const row = add("tr","",table);
        for (const cell of line.slice(1,-1).split("|")) inline(add(type,"",row),cell.trim());
      } else if (line.startsWith("- ")) {
        list ||= add("ul","");
        inline(add("li","",list), line.slice(2));
      } else {
        inline(add(line.startsWith("#") ? "h3" : "p",""), line.replace(/^(?:#+ |>\s*)/,""));
      }
    }
  }

  function checksums(text) {
    add("p", "Compare the hash of your file with its SHA-256 below. A matching hash checks file integrity. It cannot verify the publisher.");
    for (const line of text.split(/\r?\n/)) {
      const match = /^([a-f0-9]{64})\s+\*?(.+)$/i.exec(line);
      if (!match) continue;
      add("strong", match[2]);
      add("pre", match[1]);
    }
  }
  document.addEventListener("click", async event => {
    const link = event.target.closest("a[data-doc]");
    if (!link || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    const card = published.querySelector(".version-files");
    const install = link.hash === "#install";
    const global = !install && !link.closest(".version-files");
    openReader(link.dataset.doc, global ? "Odyssey" : context(card));
    if (install) return installation(card);
    const controller = pending = new AbortController();
    const loading = add("p", "Loading…");
    loading.setAttribute("role", "status");
    try {
      const response = await fetch(link.href, {signal:controller.signal});
      if (!response.ok) throw Error("Document unavailable");
      const text = await response.text();
      if (pending !== controller || controller.signal.aborted) return;
      body.replaceChildren();
      if (link.pathname.endsWith("checksums.txt")) checksums(text);
      else if (link.pathname.endsWith("license.txt")) add("pre",text);
      else if (link.pathname.endsWith("BUILD.txt")) {
        for (const block of text.trim().split(/\r?\n\r?\n/)) {
          const lines = block.split(/\r?\n/);
          if (lines.length > 1) add("h3",lines.shift());
          add("p",lines.join("\n")).className = "build-info";
        }
      } else markdown(text);
      body.scrollTop = 0;
    } catch {
      if (pending !== controller || controller.signal.aborted) return;
      body.replaceChildren();
      add("p", "Couldn’t load this document. Check your connection and try again.");
      const retry = add("button","Try again");
      retry.className = "pill small";
      retry.onclick = () => link.click();
    }
  });
})();
