# Building

Host requirements: rustup (toolchain auto-installs from `rust-toolchain.toml`).

```bash
cargo build --workspace
cargo test --workspace
```

## Android app

Needs: JDK 17, the Android SDK (platform 35, build-tools 36.0.0) with NDK 27.2.12479018, and the Rust
target (`rustup target add aarch64-linux-android`).

```bash
scripts/build-android-core.sh          # Rust core -> android/app/src/main/jniLibs/arm64-v8a/
cd android && ./gradlew :app:assembleDebug   # also runs the script above first
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

`android/local.properties` (not committed) must point at the SDK: `sdk.dir=/path/to/Android/sdk`.
Only arm64 is built. The app is debug-signed; there is no release configuration yet.

In the app: **Ports → Elegir archivo** generates a port from your own decrypted `.3ds`;
**Ajustes → Fuente compartida → Importar** takes `shared_font.bin` from your own console
(games draw their text with it).
