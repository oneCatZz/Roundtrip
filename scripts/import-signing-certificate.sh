#!/bin/bash
# 把仓库 Secrets 里的 macOS 签名证书导入临时钥匙串，并把签名身份写进
# $GITHUB_ENV。每次都用同一张证书签名，应用的签名要求就不会变，升级后
# 系统钥匙串里存的密钥还能直接读，不会再弹窗要求授权。没有 Secret 时
# （比如来自 fork 的 PR）什么也不做，应用用 ad-hoc 签名。
set -euo pipefail

if [ -z "${MACOS_CERTIFICATE_P12:-}" ]; then
  echo "没有签名证书，使用 ad-hoc 签名。"
  exit 0
fi

keychain="$RUNNER_TEMP/roundtrip-signing.keychain-db"
p12="$RUNNER_TEMP/roundtrip-signing.p12"
password=$(openssl rand -hex 16)
trap 'rm -f "$p12"' EXIT

printf '%s' "$MACOS_CERTIFICATE_P12" | base64 --decode > "$p12"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
# 让 codesign 不弹窗就能用私钥
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" > /dev/null
# codesign 只在用户的钥匙串搜索列表里找身份
# shellcheck disable=SC2046
security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')

# 自签名证书不受信任，所以不加 -v，在全部身份里找；临时钥匙串里只有这一张
identity=$(security find-identity -p codesigning "$keychain" | awk '/\)/ {print $2; exit}')
if [ -z "$identity" ]; then
  echo "证书里没有可用于代码签名的身份。" >&2
  exit 1
fi
echo "MACOS_SIGNING_IDENTITY=$identity" >> "$GITHUB_ENV"
echo "MACOS_SIGNING_KEYCHAIN=$keychain" >> "$GITHUB_ENV"
echo "签名身份：$identity"
