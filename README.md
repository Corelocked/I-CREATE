# iCreate

iCreate is a digital painting app for Windows and Android. Draw with a mouse, touch, or a pen, and organize your artwork in a local gallery.

## Download

Get the current builds from [GitHub Releases](https://github.com/Corelocked/I-CREATE/releases/latest).

| Platform | Install |
| --- | --- |
| Windows x64 | Extract the Windows ZIP and run `icreate.exe`. |
| Android ARM64 | Open the signed APK on your device. Requires Android 9 or later and Vulkan support. |

## Getting started

Create a canvas from **Home**, choose a brush, and start drawing. Use **Layers** to add paint layers, folders, and masks. Use **Tools** for selections, gradients, text, guides, and canvas adjustments.

- **Windows** — Scroll to zoom and hold **Space** while dragging to pan. Press **Ctrl+Z** to undo or **Ctrl+Shift+Z** to redo. Use **[** and **]** to change brush size.
- **Android** — Pinch to zoom. Tap with two fingers to undo or three fingers to redo. Drag the size, opacity, or stabilizer control to adjust it.
- **Files** — Keep editable artwork in iCreate’s native format. Open or export layered Photoshop PSD files, export a finished image as PNG, or export a recorded timelapse as MP4.

## Features

- Custom and dual brushes, stabilization, symmetry, smudge, blur, and liquify.
- Layer folders, masks, blend modes, and an artwork overview.
- Selections, clipboard copy and paste, distortion and warp, crop, and resize.
- Editable text, gradients, and drawing guides.
- Brush imports from Photoshop, Procreate, and ibisPaint.

## Build from source

The desktop app uses stable Rust. On Windows, use the MSVC Rust toolchain with Visual Studio C++ build tools installed.

```sh
cargo build --release --locked -p platform-desktop
cargo test --workspace --locked
```

On Windows, the executable is `target/release/icreate.exe`. The renderer tests require a compatible GPU adapter.

For Android, install Python, a JDK, and the Android SDK with build tools, a platform, and the NDK. Set `ANDROID_HOME` if the SDK is installed outside its default location. A full APK build uses the signing files described in [the Android build script](android/build.py).

```sh
python android/build.py --check
python android/build.py --abi arm64
```

Open a [GitHub issue](https://github.com/Corelocked/I-CREATE/issues) to report a bug. Include the iCreate version, operating system, and steps to reproduce it.
