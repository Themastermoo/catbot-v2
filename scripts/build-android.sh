#!/usr/bin/env bash
# Builds the Catbot V2 Android companion APK into dist/catbot-v2.apk.
# Uses its own isolated V2 signing keystore at ~/.local/share/catbot-v2/android-key
# (never touches Catbot V1's keystore or ~/Projects/*-android-key).
set -euo pipefail
cd "$(dirname "$0")/.."
REPO="$(pwd)"

ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_HOME
KEY_DIR="${CATBOT_V2_ANDROID_KEY_DIR:-$HOME/.local/share/catbot-v2/android-key}"
KEYSTORE="$KEY_DIR/catbot-v2-release.keystore"
PASSFILE="$KEY_DIR/password"
OUT="${CATBOT_V2_ANDROID_OUT:-$REPO/dist/catbot-v2.apk}"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
CODE="${CATBOT_V2_ANDROID_CODE:-$(( ($(date -u +%s) - $(date -u -d 2026-01-01 +%s)) / 60 ))}"

export CATBOT_V2_VERSION="$VERSION"
export CATBOT_V2_ANDROID_CODE="$CODE"

say() { printf '\033[1;36m%s\033[0m\n' "$*"; }
stop() { printf '\033[1;31m%s\033[0m\n' "$*" >&2; exit 1; }

[[ -d "$ANDROID_HOME" ]] || stop "Android SDK not found at $ANDROID_HOME."
if ! command -v java >/dev/null 2>&1; then
  for cand in "${JAVA_HOME:-}" "$HOME/.local/share/catbot-v2/jdk-17" /usr/lib/jvm/java-17-openjdk-amd64 /usr/lib/jvm/java-21-openjdk-amd64; do
    if [[ -n "$cand" && -x "$cand/bin/java" ]]; then
      export JAVA_HOME="$cand"
      export PATH="$JAVA_HOME/bin:$PATH"
      break
    fi
  done
fi
command -v java >/dev/null || stop "JDK 17+ (java/keytool) is not installed. Run: sudo apt install openjdk-17-jdk-headless"
BUILD_TOOLS="$(ls -d "$ANDROID_HOME"/build-tools/*/ 2>/dev/null | sort -V | tail -1)"
[[ -n "$BUILD_TOOLS" ]] || stop "No Android build-tools found under $ANDROID_HOME/build-tools."

GRADLE_BIN="$(command -v gradle || ls "$HOME"/.gradle/wrapper/dists/gradle-*/**/gradle-*/bin/gradle 2>/dev/null | head -1 || true)"
[[ -n "$GRADLE_BIN" ]] || stop "Gradle not found on PATH or ~/.gradle/wrapper/dists. Install gradle or open android/ in Android Studio."

say "Building Catbot V2 Android companion v$VERSION (code $CODE)..."
(cd "$REPO/android" && "$GRADLE_BIN" assembleRelease)

UNSIGNED="$(ls "$REPO"/android/app/build/outputs/apk/release/*-unsigned.apk 2>/dev/null | head -1)"
[[ -n "$UNSIGNED" ]] || stop "Gradle did not produce an unsigned release APK."

if [[ ! -f "$KEYSTORE" ]]; then
  say "Creating isolated Catbot V2 signing keystore in $KEY_DIR..."
  mkdir -p "$KEY_DIR" && chmod 700 "$KEY_DIR"
  head -c 24 /dev/urandom | base64 | tr -d '/+=' >"$PASSFILE"
  chmod 600 "$PASSFILE"
  keytool -genkeypair -keystore "$KEYSTORE" -storepass:file "$PASSFILE" -keypass:file "$PASSFILE" \
    -alias catbot-v2 -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Catbot V2, O=Moo" >/dev/null
  chmod 600 "$KEYSTORE"
fi

mkdir -p "$(dirname "$OUT")"
"$BUILD_TOOLS/zipalign" -f -p 4 "$UNSIGNED" "$OUT.aligned"
"$BUILD_TOOLS/apksigner" sign --ks "$KEYSTORE" --ks-pass "file:$PASSFILE" --ks-key-alias catbot-v2 \
  --out "$OUT" "$OUT.aligned"
rm -f "$OUT.aligned" "$OUT.idsig"
"$BUILD_TOOLS/apksigner" verify "$OUT"
GIT_COMMIT="$(git rev-parse HEAD 2>/dev/null || echo unknown)"
printf '{"version":"%s","git_commit":"%s","artifact":"%s"}\n' "$VERSION" "$GIT_COMMIT" "$(basename "$OUT")" \
  > "${OUT}.build.json"
say "Done: $OUT ($(du -h "$OUT" | cut -f1)), version $VERSION, code $CODE"
