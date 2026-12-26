# Desktop release matrix

**Release qualification is open.** All 19 package and desktop combinations below are untested in real two-login sessions for this revision. The [earlier private KWin probes](qualification-2026-12-22.md) and the synthetic report tests exercise narrower behavior. Neither qualifies a package. Retain installation, upgrade, removal and rollback evidence separately under the [release checklist](release-checklist.md).

| Manifest target | Distribution and package | Required desktop IDs | Planned sessions | Real results |
| --- | --- | --- | --- | --- |
| `fedora-rpm` | Fedora RPM | KDE (Plasma), GNOME | wayland | Untested |
| `debian-deb` | Debian DEB | XFCE | x11 | Untested |
| `ubuntu-deb` | Ubuntu DEB | GNOME | wayland | Untested |
| `linuxmint-deb` | Linux Mint DEB | CINNAMON | x11 | Untested |
| `arch` | Arch native | HYPRLAND, SWAY | wayland | Untested |
| `flatpak` | Flatpak on the hosts above | KDE, GNOME, XFCE, CINNAMON, HYPRLAND, SWAY | Match host | Untested |
| `appimage` | AppImage on the hosts above | KDE, GNOME, XFCE, CINNAMON, HYPRLAND, SWAY | Match host | Untested |

Record a separate claim and run for every supported session type, including both `wayland` and `x11` where offered. Hyprland and Sway require Wayland. The verifier requires at least one session per table combination and every additional session declared in the manifest. An unlisted session remains untested. Review the planned list against the release's actual targets before testing.

## Freeze the inputs

Use a clean checkout of the same revision on every builder. Record the compiler, enabled features, target architecture, OS version and GTK version in the build log. Create a source inventory **outside** the checkout and compare the hashes across builders.

```sh
git status --short
git rev-parse HEAD
git ls-files -z | LC_ALL=C sort -z | xargs -0 sha256sum > "$HOME/odyssey-source.sha256"
sha256sum "$HOME/odyssey-source.sha256" Cargo.lock
cargo test --locked --example desktop-release
cargo build --locked --example desktop-release
```

Keep the test utility on the host. The installed package must work without the build tree. On each clean target install only the candidate under test. Preserve the package file and hash both it and its installed Odyssey executable, including any stripping done during packaging.

- For native packages use `binary=/usr/bin/odyssey` and set `artifact` to the local RPM, DEB or Arch package path.
- For a user Flatpak installation use `binary="$(flatpak info --user --show-location io.github.kochi_labs.Odyssey)/files/bin/odyssey"` and keep the original bundle as the artifact.
- For AppImage set `artifact` to the absolute path of the trusted image. In a fresh temporary directory run `"$artifact" --appimage-extract` and use `binary="$PWD/squashfs-root/usr/bin/odyssey"`. Launch the image itself via a host launcher named `io.github.kochi_labs.Odyssey.desktop`. Confirm it passes folder arguments and uses a stable image path. A missing launcher or unavailable artifact leaves the case open.

Install gettext on the verifier host for `msgunfmt` and `msgcmp`. The verifier checks each catalog against the message template embedded at build time. Run the read-only payload check with the target ID from the table and the extracted or installed binary. For example, on Fedora run

```sh
target/debug/examples/desktop-release verify-payload fedora-rpm "$binary"
sha256sum "$artifact" "$binary"
```

The check reads the executable permissions, desktop launcher, D-Bus service, icon, software metadata, native Xfce helper and locale catalogs. It never starts the installed application. Both login steps repeat the check and record the `payload` digest. Reports for the same artifact must agree. Regenerate older reports that lack the digest. Staging and extraction alone cannot establish desktop behavior.

Create one JSON file named `release.json` outside the reports directory. Use lowercase SHA-256 values throughout. Set `source` to the inventory hash and `lock` to the Cargo.lock hash. This abbreviated example shows the field names. Replace the placeholders and include all claims before use.

```json
{
  "source": "<inventory hash>",
  "lock": "<Cargo.lock hash>",
  "claims": [
    {
      "target": "fedora-rpm",
      "desktop": "KDE",
      "session": "wayland",
      "artifact": "<RPM hash>",
      "binary": "<installed executable hash>"
    }
  ]
}
```

Archive the exact manifest bytes and record `sha256sum release.json` independently with the reviewed build logs. Distribute identical copies to the testers. Each report records the manifest digest, input hashes and matched claim. Changing even the whitespace invalidates earlier results. The tool checks consistency. The operator must attest that the packages came from the recorded sources and protect the manifest and reports from substitution.

## Run each claim

Use disposable accounts and test data only. Keep all settings changes inside those accounts. Install the peer file manager and ensure `pgrep`, `timeout`, `xdg-mime`, `xdg-open` and `gdbus` are available. Defaults are Dolphin, Nautilus, Thunar, Nemo and Thunar for both Wayland compositors. Set `ODYSSEY_RELEASE_PEER` to an installed executable name such as `nemo` in **both** logins to test another peer. Start with the previous folder handler or an unset handler. A failed query blocks collection.

For example, place the built verifier in `~/bin` and the manifest and candidate in the disposable user's home. Set the same variables in both logins, adjusting the target and paths for the package.

```sh
target=fedora-rpm
artifact="$HOME/candidate.rpm"
binary=/usr/bin/odyssey
"$HOME/bin/desktop-release" start "$HOME/reports" "$binary" "$HOME/release.json" "$target" "$artifact"
```

Follow the prompt. For native packages select Odyssey for folders and Show in Folder, including the Xfce helper on Xfce. For the portable cases explicitly choose the folder default through the host. Sign out completely, then sign in to the same desktop and session type with a fresh session bus. Before opening another file manager run the second command.

```sh
"$HOME/bin/desktop-release" check "$HOME/reports" "$binary" "$HOME/release.json" "$target" "$artifact"
```

The verifier checks the desktop process, session type, native distribution ID, package and executable hashes, effective folder association and activation. Native runs check the FileManager1 and application D-Bus owner executables. AppImage runs check the application owner. Flatpak runs check for the application bus name and a matching sandbox child executable via `flatpak ps` and `/proc`. The bus proxy prevents direct verification of the application owner in this case. Portable reports cover host-mediated reveal and restoration only. They make no FileManager1 ownership claim.

Type `PASS` only after performing each prompt, including transfers with the peer, browser downloads, notifications, USB ejection, accessibility and restoration. Verify the original default returns, including an empty result if initially unset. If interrupted, restore the account manually and preserve the failed run separately. Use a fresh directory for retries.

Collect the completed `TARGET-DESKTOP-SESSION.json` files in one empty directory without overwriting collisions. Recheck the archived manifest digest. Missing, extra, duplicate, incomplete or mismatched evidence blocks the gate.

```sh
cargo run --locked --example desktop-release -- verify-matrix "$HOME/all-reports" "$HOME/release.json"
```

For a partial check using one native executable, omit the last three arguments to `start` and `check`. Run `desktop-release verify-six REPORTS BINARY` for all six desktops or `desktop-release verify REPORTS BINARY` for the original KDE, GNOME, Xfce and Cinnamon reports. These commands check one report per desktop and do not establish package coverage.
