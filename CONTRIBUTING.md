# 贡献指南

## 提交信息风格

所有 commit 消息遵循 pjh-commit-style，规范全文在 `~/.agents/skills/pjh-commit-style/`。

主题一行，格式 `<type>: <描述>`，破坏性变更写 `<type>!: <描述>`：

- type 限定 11 类：`feat` / `fix` / `docs` / `style` / `refactor` / `perf` / `test` / `build` / `ci` / `chore` / `revert`
- 不带 scope，第一行含 type 与 `!` 共不超过 50 字符
- 描述用英文祈使句，冒号后小写（专有名词与代码标识符除外），结尾不加句号
- 禁用模糊词：update、improve、misc、wip、various changes、fix bug、address feedback、handle、clean up、tweak 及其变形
- 正文必须存在，每行不超过 72 列，段间一个空行，纯英文
- `fix` 用 Problem、Root cause、Fix 三节，`feat` 用 Motivation、Design 两节，`refactor` 与 `perf` 用 Motivation、Change 两节且 `perf` 必须有 Numbers 节；其余类型一段白话
- 缩写首次出现给释义，署名尾行一律禁止
- 破坏性变更主题加 `!`，末尾加 `BREAKING CHANGE:` 尾行说明迁移方式

版本推进独立成提交：`build: bump version to X.Y.Z`，正文列出所载内容，不与其他改动混写。

示例：

```
fix: root the global lexical environment in GC
feat: add mark-sweep GC for the session arena
build: bump version to 0.21.85
```

## 构建产物清理

`target/` 是生成物，不提交。`cargo clean` 会清空全部构建缓存，下次构建需要全量重编，只在确实需要时使用。

只需要回收旧产物时，可以手动删除 `target/debug/deps/` 与 `target/debug/build/` 中不再被当前构建引用的旧哈希目录，以及中断链接遗留的临时文件（隐藏名加数字后缀，正常链接结束会改名，留下的不会被 cargo 复用）。删除前确认没有 cargo 进程正在运行，并且不要改动当前构建正在使用的哈希目录。