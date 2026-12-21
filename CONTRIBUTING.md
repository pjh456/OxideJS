# 贡献指南

## 提交信息风格

所有 commit 消息遵循统一格式：

```
type: 中文描述
```

- type 限定：`fix` / `feat` / `perf` / `refactor` / `test` / `docs` / `chore` / `style` / `bench` / `build` / `ci`
- 不带 scope
- 描述写"改了什么、为什么"，不写实现步骤
- 不引用内部编号、任务号或平台特定信息
- 合并提交与回退提交使用 git 默认格式（`Merge ...` / `Revert ...`）

示例：

```
feat: Temporal.PlainTime round 舍入（真因子校验 + 跨午夜取模）
fix: 闭包链式捕获越界改编译错误早暴露防静默错值
perf: 字符串拼接消除冗余拷贝
```

## 构建产物清理

`target/` 是生成物，不提交。`cargo clean` 会清空全部构建缓存，下次构建需要全量重编，只在确实需要时使用。

只需要回收旧产物时，可以手动删除 `target/debug/deps/` 与 `target/debug/build/` 中不再被当前构建引用的旧哈希目录，以及中断链接遗留的临时文件（隐藏名加数字后缀，正常链接结束会改名，留下的不会被 cargo 复用）。删除前确认没有 cargo 进程正在运行，并且不要改动当前构建正在使用的哈希目录。
