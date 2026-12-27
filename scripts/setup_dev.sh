#!/usr/bin/env bash
# OxideJS 开发环境幂等初始化脚本（新克隆 / 新机器运行一次即可）。
# 职责：
#   1. 配置 git core.hooksPath 指向仓库受控的 scripts/hooks；
#   2. 写入本地 .git/info/exclude 忽略项（.opencode/、__pycache__/）；
#   3. 校验编译/测试/辅助工具链是否齐备并给出可复制的安装提示。
set -euo pipefail

export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.opencode/bin:$PATH"
REPO_ROOT="$(git rev-parse --show-toplevel)"
cd "$REPO_ROOT"

# 1. 启用仓库托管的 Git hooks
chmod +x scripts/hooks/pre-commit scripts/hooks/commit-msg scripts/hooks/pre-push
git config core.hooksPath scripts/hooks
echo "ok   git core.hooksPath -> scripts/hooks"

# 清理早期复制在 .git/hooks/ 下的同名旧钩子，避免多份副本混淆
for h in pre-commit commit-msg pre-push post-commit; do
  if [ -f ".git/hooks/$h" ]; then
    rm -f ".git/hooks/$h"
    echo "ok   清理旧副本 .git/hooks/$h"
  fi
done

# 2. 确保本地 exclude 包含 AI/缓存目录（不污染仓库 .gitignore）
exclude_file="$(git rev-parse --git-path info/exclude)"
mkdir -p "$(dirname "$exclude_file")"
touch "$exclude_file"
for pat in ".opencode/" "__pycache__/"; do
  if ! grep -qxF "$pat" "$exclude_file"; then
    printf '%s\n' "$pat" >> "$exclude_file"
    echo "ok   添加 $pat 到 $exclude_file"
  fi
done

# 3. 检查工具链与常用工具（只检查不强改全局环境）
missing=0
check_cmd() {
  local name="$1"
  local hint="$2"
  if command -v "$name" >/dev/null 2>&1; then
    printf 'ok   %-16s %s\n' "$name" "$(command -v "$name")"
  else
    printf 'WARN %-16s 未找到（%s）\n' "$name" "$hint"
    missing=$((missing + 1))
  fi
}

check_cmd cargo "安装 Rust toolchain（rustup）"
check_cmd python3 "安装 Python 3.11+"
check_cmd sccache ".cargo/config.toml 启用了 rustc-wrapper=sccache，缺省将无法编译"
check_cmd cargo-nextest "日常单测要求：cargo install cargo-nextest --locked"
if command -v cargo-deny >/dev/null 2>&1; then
  printf 'ok   %-16s %s\n' "cargo-deny" "$(command -v cargo-deny)"
else
  printf 'WARN %-16s 未找到（可选：cargo install cargo-deny --locked；本地静态脚本 check_deny_policy.py 已覆盖工作区许可条目）\n' "cargo-deny"
fi

if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "x86_64" ]; then
  check_cmd mold ".cargo/config.toml 配置了 -fuse-ld=mold，缺失将链接失败"
fi

if command -v rustup >/dev/null 2>&1; then
  active_comps="$(rustup component list --installed 2>/dev/null || true)"
  for comp in rustfmt clippy; do
    if printf '%s\n' "$active_comps" | grep -q "^${comp}"; then
      printf 'ok   %-16s 已安装\n' "$comp"
    else
      printf 'WARN %-16s 未安装（rustup component add %s）\n' "$comp" "$comp"
      missing=$((missing + 1))
    fi
  done
fi

if command -v w1mer >/dev/null 2>&1; then
  printf 'ok   %-16s %s\n' "w1mer" "$(command -v w1mer)"
  if ! w1mer require --min 0.6.0 >/dev/null 2>&1; then
    echo "WARN w1mer            版本低于 0.6.0，请升级（role_done 门禁依赖该版本）"
    missing=$((missing + 1))
  fi
else
  echo "WARN w1mer            未在 PATH（安装二进制后运行 w1mer install --link；说明见 ~/.agents/skills/w1mer/SKILL.md）"
fi

if [ "$missing" -gt 0 ]; then
  echo
  echo "setup_dev: 钩子与 Git 配置已就绪，另有 $missing 项工具告警，请按上方提示补齐。"
else
  echo
  echo "setup_dev: 全部初始化检查通过。"
fi
