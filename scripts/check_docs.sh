#!/usr/bin/env bash
# 稳定层文档事实校验：防止 .w1mer/codebase/ 的 STACK / STRUCTURE / CONVENTIONS
# 与仓库实际配置漂移。
#
# 用法: scripts/check_docs.sh
#   无参数。只读仓库文件，不编译、不联网。
#
# 校验项：
#   1. crate 数：Cargo.toml members / STACK / STRUCTURE / INDEX 注册表一致；
#   2. 模块文档：每个 crate 有 codebase/<crate>.md，且无孤立文档；
#   3. release profile：opt-level / lto / codegen-units / panic 与 STACK 一致；
#   4. 工具链：edition / rust-version 与 STACK 一致；
#   5. 测试命令：STACK 用 nextest，不写日常 cargo test；
#   6. lints：每个 crate 继承 workspace lints，STACK 有说明；
#   7. 依赖方向：builtins（含嵌套子 crate）与 oxide_props / oxide_async 不依赖
#      oxide_vm，oxide_vm 与 oxide_async 常规依赖不含 oxide_builtins 伞 crate
#      （dev-dependency 除外）；
#   8. STRUCTURE 覆盖全部 crate，CONVENTIONS 不含已证伪的错误处理说法；
#   9. thiserror 全 crate 可用；anyhow 只允许进程边界（oxide_cli、
#      oxide_engine、oxide_test262）。
#
# 退出码: 0 全部通过；1 有漂移；2 环境缺失（python3 或必要文件）。

set -u

cd "$(dirname "$0")/.." || exit 2

command -v python3 >/dev/null 2>&1 || {
  echo "缺 python3，无法校验依赖边" >&2
  exit 2
}

docdir=".w1mer/codebase"
stack="$docdir/STACK.md"
structure="$docdir/STRUCTURE.md"
conventions="$docdir/CONVENTIONS.md"
index="$docdir/INDEX.md"

for f in "$stack" "$structure" "$conventions" "$index"; do
  [ -f "$f" ] || {
    echo "缺文档：$f" >&2
    exit 2
  }
done

fails=0
ok() { printf 'ok   %-24s %s\n' "$1" "$2"; }
fail() {
  printf 'FAIL %-24s %s\n' "$1" "$2"
  fails=$((fails + 1))
}

# ---------- 1. crate 数 ----------
actual_crates="$(awk '/^members = \[/{f=1;next}/^\]/{f=0}f' Cargo.toml | grep -c '"crates/')"
[ "$actual_crates" -gt 0 ] || {
  echo "Cargo.toml 未解析到 workspace members" >&2
  exit 2
}
ok crate-count "实际 $actual_crates"

for pair in "STACK:$stack" "STRUCTURE:$structure"; do
  name="${pair%%:*}"
  path="${pair#*:}"
  declared="$(grep -oE '[0-9]+ 个 crate' "$path" | head -n1 | grep -oE '[0-9]+')"
  if [ "$declared" = "$actual_crates" ]; then
    ok "crate-count-$name" "$declared"
  else
    fail "crate-count-$name" "声明 ${declared:-缺失}，实际 $actual_crates"
  fi
done

# ---------- 2. 模块文档与注册表 ----------
# 嵌套 builtins 子 crate 的模块文档按 INDEX 映射（统一指向 oxide_builtins.md）。
doc_for() {
  if [ -f "$docdir/$1.md" ]; then
    printf '%s.md' "$1"
  else
    awk -F'|' -v c="$1" '
      { gsub(/^ +| +$/, "", $2); gsub(/^ +| +$/, "", $3) }
      $2 == c { print $3; exit }
    ' "$index"
  fi
}

crate_name() {
  awk -F'"' '/^name *=/{print $2; exit}' "$1"
}

manifests=(crates/*/Cargo.toml crates/*/*/Cargo.toml)

missing_docs=()
for manifest in "${manifests[@]}"; do
  c="$(crate_name "$manifest")"
  [ -n "$c" ] || continue
  doc="$(doc_for "$c")"
  [ -n "$doc" ] && [ -f "$docdir/$doc" ] || missing_docs+=("$c")
done
if [ ${#missing_docs[@]} -eq 0 ]; then
  ok module-docs "$actual_crates/$actual_crates"
else
  fail module-docs "缺文档：${missing_docs[*]:-}"
fi

orphans=()
for doc in "$docdir"/oxide_*.md; do
  c="$(basename "$doc" .md)"
  [ -f "crates/$c/Cargo.toml" ] || orphans+=("$c")
done
if [ ${#orphans[@]} -eq 0 ]; then
  ok module-docs-orphan "0"
else
  fail module-docs-orphan "无对应 crate：${orphans[*]:-}"
fi

registry_rows="$(grep -cE '^\| oxide_[a-z0-9_]+ \|' "$index")"
if [ "$registry_rows" = "$actual_crates" ]; then
  ok index-registry "$registry_rows"
else
  fail index-registry "注册表 $registry_rows 行，实际 $actual_crates 个 crate"
fi

for manifest in "${manifests[@]}"; do
  c="$(crate_name "$manifest")"
  [ -n "$c" ] || continue
  grep -qE "^\| $c \|" "$index" || fail index-entry "注册表缺 $c"
done

# ---------- 3. release profile ----------
profile_val() {
  awk -v k="$1" '
    /^\[profile\.release\]/ { f=1; next }
    /^\[/ { f=0 }
    f && $0 ~ "^"k" *=" {
      sub(/^[^=]*= */, ""); gsub(/"/, ""); print; exit
    }
  ' Cargo.toml
}

for key in opt-level lto codegen-units panic; do
  val="$(profile_val "$key")"
  [ -n "$val" ] || {
    fail profile "Cargo.toml 缺 profile.release.$key"
    continue
  }
  if grep -qF "$key = \"$val\"" "$stack" || grep -qF "$key = $val" "$stack"; then
    ok "profile-$key" "$val"
  else
    fail "profile-$key" "Cargo.toml=$val，STACK 未同步"
  fi
done

# ---------- 4. 工具链 ----------
edition="$(awk -F'"' '/^\[workspace\.package\]/{f=1;next}/^\[/{f=0}f && /^edition *=/{print $2;exit}' Cargo.toml)"
msrv="$(awk -F'"' '/^\[workspace\.package\]/{f=1;next}/^\[/{f=0}f && /^rust-version *=/{print $2;exit}' Cargo.toml)"
if [ -n "$edition" ] && grep -qF "edition $edition" "$stack"; then
  ok edition "$edition"
else
  fail edition "Cargo.toml=${edition:-缺失}，STACK 未同步"
fi
if [ -n "$msrv" ] && grep -qF "rust-version = $msrv" "$stack"; then
  ok rust-version "$msrv"
else
  fail rust-version "Cargo.toml=${msrv:-缺失}，STACK 未同步"
fi

# ---------- 5. 测试命令 ----------
if grep -qF "cargo nextest run" "$stack"; then
  ok test-command "nextest"
else
  fail test-command "STACK 未声明 nextest"
fi
if grep -qF "cargo test -p" "$stack"; then
  fail test-command "STACK 仍把 cargo test -p 写成日常命令"
fi

# ---------- 6. lints 继承 ----------
lints_ok=0
for manifest in "${manifests[@]}"; do
  if awk '/^\[lints\]/{f=1;next}/^\[/{f=0}f && /^workspace *= *true/{found=1}END{exit found?0:1}' "$manifest"; then
    lints_ok=$((lints_ok + 1))
  else
    fail lints "$(crate_name "$manifest") 未继承 workspace lints"
  fi
done
# shellcheck disable=SC2016  # 反引号是字面量，不做命令替换
if grep -qF '`[lints] workspace = true`' "$stack"; then
  ok lints-inherit "$lints_ok/$actual_crates"
else
  fail lints-inherit "STACK 未说明 workspace lints 继承"
fi

# ---------- 7. 依赖方向与 thiserror/anyhow ----------
if ! python3 - "$actual_crates" <<'PY'
import glob, sys, tomllib
fails = 0
def fail(msg):
    global fails
    print(f"FAIL dependency{'':<14} {msg}")
    fails += 1

forbidden = {
    "oxide_builtins": "oxide_vm",
    "oxide_vm": "oxide_builtins",
    "oxide_cfg": "oxide_vm",
    "oxide_liveness": "oxide_vm",
    "oxide_dce": "oxide_vm",
    "oxide_regalloc": "oxide_vm",
    "oxide_props": "oxide_vm",
    "oxide_async": "oxide_vm",
    "oxide_async": "oxide_builtins",
}
edges = 0
for path in sorted(glob.glob("crates/*/Cargo.toml") + glob.glob("crates/*/*/Cargo.toml")):
    data = tomllib.load(open(path, "rb"))
    name = data["package"]["name"]
    deps = data.get("dependencies", {})
    edges += sum(1 for k in deps if k.startswith("oxide_"))
    bad = forbidden.get(name)
    if bad and bad in deps:
        fail(f"{name} 的 [dependencies] 含 {bad}（只允许 dev-dependency）")
    if name.startswith("oxide_builtins") and "oxide_vm" in deps:
        fail(f"{name} 的 [dependencies] 含 oxide_vm（只允许 dev-dependency）")
    for k in deps:
        if k == "anyhow" and name not in ("oxide_cli", "oxide_engine", "oxide_test262"):
            fail(f"{name} 在非进程边界引入 anyhow")

if fails == 0:
    print(f"ok   dependency{'':<21} {edges} 条 workspace 依赖边，无禁止边")
sys.exit(1 if fails else 0)
PY
then
  fails=$((fails + 1))
fi

# ---------- 8. STRUCTURE 覆盖与 CONVENTIONS 口径 ----------
missing_struct=()
for manifest in "${manifests[@]}"; do
  c="$(crate_name "$manifest")"
  [ -n "$c" ] || continue
  grep -qF "$c" "$structure" || missing_struct+=("$c")
done
if [ ${#missing_struct[@]} -eq 0 ]; then
  ok structure-coverage "$actual_crates/$actual_crates"
else
  fail structure-coverage "STRUCTURE 未提及：${missing_struct[*]:-}"
fi

if grep -qF "各 crate 定义简单错误枚举" "$conventions"; then
  fail conventions-error "仍含已证伪的「各 crate 定义错误枚举」说法"
else
  ok conventions-error "无已证伪说法"
fi

echo
if [ "$fails" -eq 0 ]; then
  echo "check_docs: 全部通过"
  exit 0
fi
echo "check_docs: $fails 项漂移，请同步 .w1mer/codebase/ 后再提交"
exit 1
