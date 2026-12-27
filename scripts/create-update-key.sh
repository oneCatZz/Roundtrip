#!/bin/bash
# 生成应用内更新用的签名密钥，只需要运行一次：
#   私钥留在本机，并存进仓库 Secrets 的 UPDATE_SIGNING_KEY；
#   公钥写进 assets/update-key.pem，要提交，会编译进应用。
# 私钥丢了，已经装好的版本就再也不能在应用内更新，所以要另外备份。
set -euo pipefail
cd "$(dirname "$0")/.."

key="${1:-$HOME/.roundtrip-update-key.pem}"
public=assets/update-key.pem

if [[ ! -e "$key" ]]; then
  if [[ -s "$public" ]]; then
    echo "$public 里已经有公钥，但找不到私钥 ${key}。请先恢复备份，不要重新生成。" >&2
    exit 1
  fi
  (umask 077 && openssl ecparam -name prime256v1 -genkey -noout -out "$key")
fi

derived=$(openssl pkey -in "$key" -pubout)
if [[ -s "$public" && "$(cat "$public")" != "$derived" ]]; then
  echo "${key} 和 $public 不是一对，不覆盖。" >&2
  exit 1
fi
printf '%s\n' "$derived" > "$public"
gh secret set UPDATE_SIGNING_KEY < "$key"

echo "公钥已写入 ${public}，请提交。"
echo "私钥在 ${key}，请备份到安全的地方，不要提交。"
