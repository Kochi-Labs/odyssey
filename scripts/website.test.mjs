import {test} from "node:test";
import assert from "node:assert/strict";
import {mkdtemp, rm, readFile} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {releaseCard, publishedFiles, storeInstaller} from "./build-website.mjs";
import {platformFor, windowsQuickLink, packageChoices} from "../website/media/downloads.mjs";

test("quick download uses explicit OS hints and does not guess a generic Linux distro", () => {
  for (const [ua, expected] of [
    ["Windows NT 10.0; Win64; x64", "windows"], ["Linux x86_64; Fedora 44", "fedora"],
    ["Fedora; Linux x86_64", "fedora"], ["Linux x86_64; Arch Linux", "arch"],
    ["ArchLinux x86_64", "arch"], ["Ubuntu/24.04 Linux", "ubuntu"],
    ["Debian 13 Linux", "debian"], ["Linux Mint 22", "mint"],
    ["Ubuntu 22.04 Linux", "linux"], ["Fedora 43 Linux", "linux"],
    ["X11; Linux x86_64", "linux"], ["Android 13; Linux", ""],
    ["Linux aarch64", ""], ["Windows ARM64", ""], ["iPhone", ""], ["Macintosh", ""]
  ]) assert.equal(platformFor(ua, ""), expected, ua);
  assert.equal(platformFor("", "Windows"), "windows");
});

const tag = "v1.0.0-rc.3";
const asset = name => ({name, state:"uploaded", size:128,
  browser_download_url:"https://github.com/Kochi-Labs/odyssey/releases/download/" + tag + "/" + name});
const release = {tag_name:tag, published_at:"2026-12-26", prerelease:true, draft:false,
  assets:[asset("odyssey-1.0.0-rc.3-windows-x86_64.exe")]};

test("only exact public GitHub assets enter the site", () => {
  for (const changes of [{draft:true}, {published_at:null}, {tag_name:"../x"}]) {
    assert.deepEqual(publishedFiles({...release,...changes}), []);
  }
  for (const changes of [{state:"new"}, {size:0}, {browser_download_url:"https://example.org/test.exe"}]) {
    assert.deepEqual(publishedFiles({...release, assets:[{...release.assets[0],...changes}]}), []);
  }
});

test("release templates match versions including Arch and keep release prose out of HTML", async t => {
  const dir = await mkdtemp(join(tmpdir(), "odyssey-site-"));
  t.after(() => rm(dir, {recursive:true, force:true}));
  const body = "Unformatted **release** text";
  const card = await releaseCard({...release, body, assets:[
    asset("odyssey-1.0.0-rc.2-windows-x86_64.exe"), asset("odyssey-debug-windows-x86_64.exe"),
    asset("odyssey-1.0.0rc3-1-x86_64.pkg.tar.zst"), ...release.assets
  ]}, dir);
  assert.match(card, /data-platform="windows"/);
  assert.match(card, /data-platform="arch"/);
  assert.doesNotMatch(card, /rc\.2|debug|Unformatted/);
  assert.equal(await readFile(join(dir,"help",tag,"notes.txt"),"utf8"), body);
});

test("only an explicitly published Store listing becomes the Windows recommendation", () => {
  for (const flag of [undefined, "", "false", "0", "pending", "TRUE"]) {
    assert.equal(storeInstaller(flag), "");
    assert.equal(windowsQuickLink(null), "#downloads");
  }
  const url = "https://apps.microsoft.com/detail/9NQDC3PC78HJ?mode=direct";
  assert.ok(storeInstaller("true").includes(`href="${url}"`));
  assert.equal(windowsQuickLink({href:url}), url);
});

test("the portable EXE is available independently of Store publication", async t => {
  const dir = await mkdtemp(join(tmpdir(), "odyssey-site-"));
  t.after(() => rm(dir, {recursive:true, force:true}));
  const card = await releaseCard(release, dir);
  assert.ok(card.includes(`href="${release.assets[0].browser_download_url}"`));
  assert.match(card, /Download Portable EXE/);
  assert.match(card, /SmartScreen/);
  assert.doesNotMatch(card, /apps\.microsoft\.com/);
});

function card(tag, published, ids, channel="Preview") {
  return {dataset:{tag, channel, published}, querySelectorAll:() => ids.map(platform => ({dataset:{platform}}))};
}

test("RC4 with Windows and source offers the six RC3 Linux packages and current source", () => {
  const linux = ["arch","mint","ubuntu","debian","fedora","flatpak"];
  const cards = [card("rc4",4,["windows","source"]), card("rc3",3,["windows",...linux,"source"]),
    card("rc2",2,linux)];
  const choices = packageChoices(cards);
  assert.deepEqual(choices.map(({row,card}) => [row.dataset.platform,card.dataset.tag]),
    [["windows","rc4"],...linux.map(id => [id,"rc3"]),["source","rc4"]]);
  assert.deepEqual(packageChoices(cards,true).map(({row}) => row.dataset.platform), [...linux,"source"]);
});

test("a partial release prefers current packages and respects the channel and rollbacks", () => {
  const cards = [card("v3",3,["debian","source"],"Stable"), card("v4",4,["arch"],"Stable"),
    card("rc",2,["fedora"]), card("v1",1,["debian","flatpak","windows"],"Stable")];
  assert.deepEqual(packageChoices(cards).map(({row,card}) => [row.dataset.platform,card.dataset.tag]),
    [["debian","v3"],["flatpak","v1"],["source","v3"]]);
  assert.deepEqual(packageChoices([card("v1",1,["windows"])],true), []);
});
