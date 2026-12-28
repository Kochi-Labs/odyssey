// Run from the repository root with Node 22+ and curl. Serve the output directory as a static site.
import {execFile} from "node:child_process";
import {promisify} from "node:util";
import {mkdir, cp, readFile, writeFile, mkdtemp} from "node:fs/promises";
import {createHash} from "node:crypto";
import {pathToFileURL} from "node:url";

const run = promisify(execFile);
const repo = "Kochi-Labs/odyssey";
const releases = `https://github.com/${repo}/releases`;
const api = `https://api.github.com/repos/${repo}/releases`;
const formats = [
  ["windows", "-windows-x86_64.exe", "Windows x64", "Portable EXE"],
  ["arch", "-1-x86_64.pkg.tar.zst", "Arch Linux", "pacman package"],
  ["mint", "-linuxmint22-amd64.deb", "Linux Mint 22", "DEB"],
  ["ubuntu", "-ubuntu2404-amd64.deb", "Ubuntu 24.04", "DEB"],
  ["debian", "-debian13-amd64.deb", "Debian 13", "DEB"],
  ["fedora", "-fedora44-x86_64.rpm", "Fedora 44", "RPM"],
  ["flatpak", "-x86_64.flatpak", "Linux with GNOME Platform 50", "Flatpak"],
  ["source", ".tar.gz", "Source", "tar.gz"]
];

async function get(url) {
  // Hosted runners share anonymous API limits. Only the GitHub API receives
  // the job's read-only credentials. Release assets use public HTTPS URLs.
  if (url.startsWith(api) && process.env.GH_TOKEN) {
    const {stdout} = await run("gh", ["api", url], {maxBuffer:4194304,encoding:"buffer"});
    return stdout;
  }
  const {stdout} = await run("curl", ["-fsSL", "--proto", "=https", "--retry", "3",
    "--max-time", "30", "--max-filesize", "4194304", url], {maxBuffer:4194304,encoding:"buffer"});
  return stdout;
}

export function publishedFiles(release) {
  const {tag_name:tag, assets} = release;
  if (release.draft || !release.published_at || !/^v\d+\.\d+\.\d+(?:-rc\.\d+)?$/.test(tag)) return [];
  return assets.filter(file => file.state === "uploaded" && file.size > 0 &&
    /^[a-zA-Z0-9][a-zA-Z0-9+._~-]*$/.test(file.name) &&
    file.browser_download_url === `${releases}/download/${tag}/${file.name}`);
}

// The Store has its own publication schedule, independent of GitHub releases.
export function storeInstaller(live) {
  if (live !== "true") return "";
  return `<div class="package" id="store-installer">
    <div><strong>Odyssey Files for Windows x64</strong><small>Install the current Microsoft Store version with automatic updates.</small></div>
    <a class="pill small" href="https://apps.microsoft.com/detail/9NQDC3PC78HJ?mode=direct">Install from Microsoft Store</a>
  </div>`;
}

export async function releaseCard(release, dir) {
  const {tag_name:tag, prerelease} = release;
  const files = publishedFiles(release);
  const items = [];
  const version = tag.slice(1);
  for (const [id, suffix, label, kind] of formats) {
    const number = id === "arch" ? version.replace("-rc.", "rc") : version;
    const file = files.find(f => f.name === "odyssey-" + number + suffix);
    if (!file) continue;
    const note = id === "windows" ? "<small>Standalone download. Windows SmartScreen may show a warning.</small>" : "";
    items.push(`<div class="package" data-platform="${id}">
      <div><strong>${label}</strong><small>${file.name} · ${(file.size / 1048576).toFixed(2)} MiB</small>${note}</div>
      <a class="pill small" href="${file.browser_download_url}" aria-label="Download ${kind} for ${label}">Download ${kind}</a>
    </div>`);
  }
  if (!items.length) throw Error(`No supported files for ${tag}`);
  await mkdir(`${dir}/help/${tag}`, {recursive:true});
  const links = [];
  async function document(name, title, text) {
    const path = `help/${tag}/${name}`;
    await writeFile(`${dir}/${path}`, text);
    links.push(`<a href="${path}" data-doc="${title}">${title}</a>`);
  }
  await document("notes.txt", "Release notes", release.body || "No release notes were published.");
  for (const [name,title] of [["SHA256SUMS","SHA-256 checksums"],["BUILD.txt","Build details"]]) {
    const file = files.find(f => f.name === name);
    if (!file) continue;
    const raw = await get(file.browser_download_url);
    if (raw.length !== file.size || (file.digest && file.digest !== "sha256:" + createHash("sha256").update(raw).digest("hex"))) {
      throw Error(`Unexpected contents for ${tag}/${name}`);
    }
    await document(name === "BUILD.txt" ? name : "checksums.txt", title, raw);
  }
  const channel = prerelease ? "Preview" : "Stable";
  return `<div class="version-files" data-tag="${tag}" data-channel="${channel}" data-published="${Date.parse(release.published_at)}">
    ${items.join("\n")}
    <div class="flex meta">${links.join("\n")}</div>
  </div>`;
}

async function build() {
  // Only published, non-draft GitHub releases enter the site.
  const list = [];
  for (let page = 1; ; page++) {
    const batch = JSON.parse(await get(`${api}?per_page=100&page=${page}`));
    list.push(...batch.filter(r => publishedFiles(r).length));
    if (batch.length < 100) break;
  }
  list.sort((a,b) => Date.parse(b.published_at) - Date.parse(a.published_at));
  // Honor the maintainer's Latest designation, including rollbacks.
  const latest = list.some(r => !r.prerelease)
    ? JSON.parse(await get(api + "/latest")).tag_name : list[0]?.tag_name;
  const index = list.findIndex(r => r.tag_name === latest);
  if (index < 0) throw Error("No public release matches the current download");
  const [current] = list.splice(index, 1);
  await mkdir("target", {recursive:true});
  const dir = await mkdtemp("target/site-");
  await cp("website/media", dir + "/media", {recursive:true});
  const primary = await releaseCard(current, dir);
  const archive = [];
  for (const release of list) archive.push(await releaseCard(release, dir));
  const docs = [
    ["license", "LICENSE"],
    ["benchmarks", "docs/benchmarks/launch-film.md"],
    ["windows", "docs/platforms.md", "## Windows"],
    ["source", "docs/development.md", "## Run locally"]
  ];
  for (const [name,source,section] of docs) {
    let text = await readFile(source, "utf8");
    if (section) {
      const part = text.split(section + "\n")[1]?.split("\n## ")[0];
      if (!part) throw Error(`Missing ${section} in ${source}`);
      text = part.trim();
    }
    await writeFile(`${dir}/help/${name}.txt`, text);
  }
  const html = (await readFile("website/index.html","utf8"))
    .replace("<!-- store installer -->", () => storeInstaller(process.env.ODYSSEY_STORE_LIVE))
    .replace("<!-- packages -->", () => primary)
    .replace("<!-- history -->", () => archive.join("\n"))
    .replaceAll("{{latest}}", latest)
    .replaceAll("{{channel}}", current.prerelease ? "Preview" : "Stable")
    .replaceAll("{{warning}}", current.prerelease ? "" : "hidden");
  await writeFile(dir + "/index.html",html);
  await writeFile(dir + "/versions.json", JSON.stringify([current,...list].map(r => r.tag_name)));
  console.log(dir);
}
if (import.meta.url === pathToFileURL(process.argv[1]).href) await build();
