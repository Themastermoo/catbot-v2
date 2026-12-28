# Catbot V2 Android Companion Shell

Lightweight Kotlin WebView companion app (`com.catbot.v2`) that pairs with your home Catbot V2 Remote Door and renders the responsive mobile UI (`/?mobile=1`).

## Features
- Native first-run Connect & Pair screen (Tailscale Funnel or LAN URL + single-use 8-char pairing code)
- Full-screen dark-themed WebView with persistent bearer key synced via `window.CatbotAndroid`
- Live Voice Chat microphone permission forwarding (`RECORD_AUDIO` + `MODIFY_AUDIO_SETTINGS`)
- Native photo/file attachment picker
- Hardware Back button wired into Catbot V2's mobile navigation (`window.__catbotBack()`)
- Periodic background `InboxPollService` for approval asks and Team Inbox notifications

## Build
```bash
export ANDROID_HOME="$HOME/Android/Sdk"
bash scripts/build-android.sh
```
Requires Android SDK (`android-36`, `build-tools 36.0.0`), JDK 17+, and Gradle (or Android Studio).
Signing key is isolated at `~/.local/share/catbot-v2/android-key` (never touches Catbot V1's key).
