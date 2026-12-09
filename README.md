# WindowFilter

[![CI](https://github.com/bardagi/simplevideofilters/actions/workflows/ci.yml/badge.svg)](https://github.com/bardagi/simplevideofilters/actions/workflows/ci.yml)

WindowFilter applies live GPU filters over a Windows application while the application continues to receive mouse and keyboard input. It uses a Direct3D 11 overlay and runs on Windows 10 version 2004 or later and Windows 11.

## Build and run

Use the Rust MSVC toolchain and the Visual Studio C++ Build Tools with a Windows SDK.

```powershell
cargo build --release --locked
.\target\release\windowfilter.exe
```

1. Open the application you want to filter, refresh the window list, select the window, and click **Attach**.
2. Choose a **Filter preset**, then use the tabs under **Adjustments** to tune it. Scroll over a slider or crop field for small changes. **Reset** restores the preset’s values, and **Save as preset…** saves your adjustments under a new name. Effects always combine in the same order: tape and film damage first, then the color grade and palette, then the screen (curvature, scanlines, phosphor mask, glow, vignette and flicker).
3. To filter part of a window, choose **Client area** under **Capture settings** and enter the crop insets in physical pixels. **Pin on top** keeps the overlay above other windows while the target is visible.

Settings and custom presets are stored in `%APPDATA%\WindowFilter\settings.json`. The panel shows the active backend, source region dimensions, and capture frame rate.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+Alt+F | Attach to the foreground window or detach from it if already attached |
| Ctrl+Alt+Left / Right | Select the previous or next preset |
| Ctrl+Alt+B | Toggle bypass |
| Ctrl+Alt+D | Detach |

## Capture backends

- **Auto** uses Desktop Duplication on Windows 10 build 19045 and prefers Window Capture on systems that expose border control. If capture fails to start, WindowFilter tries the other backend.
- **Desktop Duplication** filters the pixels visible on the monitor containing the center of the target window. It clips windows that span displays to that monitor. Rotated displays require Window Capture. The overlay is excluded from screen captures to prevent feedback.
- **Window Capture** captures the target window directly. Windows 10 build 19045 displays a yellow capture border. Where Windows exposes border control, the app requests permission to disable it. Microsoft requires the `graphicsCaptureWithoutBorder` package capability and user consent, so the standalone Cargo build may retain the border. **Hide overlay from screen capture** controls whether Windows includes the overlay when capturing the display. A share that captures the target window directly receives the target's original content. [Microsoft capture border documentation](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.isborderrequired)

Exclusive-fullscreen applications cannot be overlaid. Protected video may appear black. The overlay can lag behind during move or resize, typically by about one frame.

## Verification

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo deny check
```

The tests cover settings and preset serialization, crop geometry, the shader constant-buffer layout, and D3D11 WARP renders that check filter values, effect order and brightness. To review the look of every built-in preset, run `cargo test --locked preview -- --ignored`; it writes BMP files to `target\preview`.

## Automation

CI runs `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked` on every push and pull request. Dependabot opens weekly pull requests for outdated crates and GitHub Actions. Pushing a tag like `v0.1.0` builds the release binary and publishes it as a GitHub release with an archive containing the executable, README and license.

Security and supply-chain checks run alongside CI: `cargo deny check` (`deny.toml`) verifies the dependency tree against the RustSec advisory database, yanked versions, license compliance and crate sources, and `cargo machete` flags unused dependencies. CodeQL scans the Rust code on pushes, pull requests and weekly, and reports findings in the repository's Security tab.

## License

MIT. See [LICENSE](LICENSE).
