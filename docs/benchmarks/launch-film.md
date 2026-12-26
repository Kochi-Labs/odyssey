# Odyssey launch film

The [48-second film](../../.github/assets/odyssey-lightning.mp4?raw=true) uses an animated interface, fictional files and two synthetic voices. The separate [README loop](../../.github/assets/odyssey-demo.webp) shows the Linux app with sample folders. The film draws on earlier Linux benchmarks. For release candidate measurements see [1.0.0-rc.1 results](2026-12-26-rc1.md).

## What the numbers mean

| Chapter | Workload and result | Measurement boundary |
| --- | --- | --- |
| Opening speed | One parent with 1,005 empty subfolders, 146.27 ms | Warm launch to first populated paint, rounded to 146 ms |
| Opening speed | 100,000 empty files, 94.97 ms | Warm launch to the full sorted item count, rounded to 95 ms |
| Memory | Odyssey 57.41 MiB, Dolphin 216.08 MiB, Nautilus 252.04 MiB, Thunar 359.89 MiB, Nemo 474.13 MiB | Main process resident memory four seconds after the count for 100,000 files. The relative reduction versus Dolphin is 100 × (1 − 57.41 / 216.08), rounded to 73%. |
| Trash and restore | 256 small files, 81.75 ms to Trash and 114.45 ms to restore | Five backend runs with GVfs ready. Excludes enumeration, verification and UI animation. |
| Customization | Folder color and star emblem | Interaction demo |

The UI moves at storytelling speed. The two launch times use different builds, workloads, display environments and stopping points. They cannot establish a ranking or predict another machine's speed.

### 1,005-subfolder measurement

Odyssey release build from working tree based on `d3cf172` with local changes, feature `trash-animation`. Binary SHA-256 `e92590f27deaab7510eaa2023625aa8bbb8f42723b73a42c98f96a7e82224f52`. Private Xvfb display at 1366 × 900, X11, GTK Cairo, private D-Bus session and profile, in-memory settings. The fixture was created before timing. Each run launched a fresh process at the same parent folder. Elapsed time runs from immediately before process creation to the first populated after-paint timestamp from [the GTK frame probe](../../src/frame_probe.rs) for the requested URI.

One warmup took 191.598 ms and was excluded. The ten measured runs in milliseconds were 153.923, 160.546, 175.609, 141.164, 142.381, 149.691, 153.142, 121.947, 132.865 and 142.849. The median was 146.27 ms.

### Other sources

The [five-manager comparison](../performance.md#five-manager-measurements) used Odyssey `09e2c57`, AC power and a private Wayland desktop. Each value is the median of ten warm launches per app. Apps signal their counts at different points. The [Trash tests](../performance.md#desktop-trash) used a private desktop Trash on Btrfs/NVMe, with names and contents checked after restoration.
