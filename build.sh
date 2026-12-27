#!/usr/bin/env bash
# 构建流程：源码 -> cargo-horizon-mod 产物 -> std 符号对齐 -> SDK 校验器。
set -euo pipefail
SDKROOT=/home/user/Doubao/chats/38457306144666114
SRC=$SDKROOT/wenbu_rods-mod
S=$SDKROOT/sdkfinal/sdk-tree/target/mod-build/standalone/wenbu_rods
DELIVER=$SRC/wenbu_rods.hmod

mkdir -p "$S/src" "$SRC/target/horizon-mod"
rm -f "$S/src"/*.rs
cp "$SRC/src/"*.rs "$S/src/"
cp "$SRC/horizon-mod.toml" "$S/"
if [[ -f "$SRC/icon.png" ]]; then cp "$SRC/icon.png" "$S/icon.png"; fi
rm -rf "$S/assets" "$S/data"
for d in assets data; do if [[ -d "$SRC/$d" ]]; then cp -r "$SRC/$d" "$S/"; fi; done
sed 's#path = ".*"#path = "../../../../crates/horizon-mod-api"#' "$SRC/Cargo.toml" > "$S/Cargo.toml"
export PATH=/home/user/.rustup/toolchains/1.99.1-x86_64-unknown-linux-gnu/bin:$PATH
cd "$S"
"$SDKROOT/sdkfinal/sdk-tree/target/fast/cargo-horizon-mod" build --wasm

python3 "$SRC/tools/realign_std.py" "$S/target/horizon-mod/wenbu_rods.hmod" "$DELIVER" \
  --std "$SDKROOT/sdkfinal/std/horizon-wasm-std-1.99.1.wasm"
cd "$SDKROOT/sdkfinal"
python3 tools/verify_mod.py "$DELIVER" --lock sdk-lock.json --std-dir std
cp "$DELIVER" "$SRC/target/horizon-mod/wenbu_rods.hmod"
echo "ok: $DELIVER"