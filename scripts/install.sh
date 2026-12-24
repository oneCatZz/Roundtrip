#!/bin/bash
# 编译、签名并安装到 /Applications，然后重新打开 Roundtrip。
# 签名身份和 GitHub 打包用的是同一张证书，所以本地装的和下载的版本
# 互相覆盖后，钥匙串里的密钥仍然可以直接读取，不会再弹窗。
set -euo pipefail
cd "$(dirname "$0")/.."

identity="${ROUNDTRIP_SIGN_IDENTITY:-Copied Code Signing}"
bundle_id=io.github.onecatzz.roundtrip
dest=/Applications/Roundtrip.app
registry=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
# 界面代码的类型嵌套很深，编译器默认的栈不够用
export RUST_MIN_STACK="${RUST_MIN_STACK:-67108864}"

is_roundtrip() {
    [[ ! -L "$1" && "$(plutil -extract CFBundleIdentifier raw "$1/Contents/Info.plist" 2>/dev/null)" == "$bundle_id" ]]
}

if [[ -e "$dest" || -L "$dest" ]] && ! is_roundtrip "$dest"; then
    echo "$dest 不是 Roundtrip，不替换。" >&2
    exit 1
fi

cargo build --release --locked
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

stage=$(mktemp -d /Applications/.roundtrip-install.XXXXXXXX)
trap 'if [[ ! -e "$stage/previous.app" ]]; then rm -rf "$stage"; fi' EXIT
app="$stage/Roundtrip.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp assets/Roundtrip.icns "$app/Contents/Resources/"
cp target/release/roundtrip "$app/Contents/MacOS/"
sed "s/__VERSION__/$version/" assets/Info.plist > "$app/Contents/Info.plist"
codesign --force --sign "$identity" "$app"
codesign --verify --strict "$app"

# 按 Bundle ID 退出正在运行的 Roundtrip，等它保存完再替换
pids=$(osascript -l JavaScript - "$bundle_id" <<'JS'
ObjC.import('AppKit')
function run(argv) {
    const apps = $.NSRunningApplication.runningApplicationsWithBundleIdentifier(argv[0])
    const ids = []
    for (let i = 0; i < apps.count; i++) {
        const app = apps.objectAtIndex(i)
        ids.push(app.processIdentifier)
        app.terminate
    }
    return ids.join(' ')
}
JS
)
for pid in $pids; do
    for ((n = 0; n < 50; n++)); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.1
    done
    if kill -0 "$pid" 2>/dev/null; then
        echo "Roundtrip 还在运行，取消安装。" >&2
        exit 1
    fi
done

if [[ -e "$dest" ]]; then
    mv "$dest" "$stage/previous.app"
fi
if ! mv "$app" "$dest"; then
    if [[ -e "$stage/previous.app" ]]; then mv "$stage/previous.app" "$dest"; fi
    exit 1
fi
"$registry" -f "$dest"
open "$dest"
rm -rf "$stage"
echo "已安装并打开 ${dest}（${version}，签名：${identity}）"
