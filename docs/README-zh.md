<div align="center">
  <img src="assets/oxidejs-logo.svg" width="250" alt="OxideJS logo" />

  <h1>OxideJS</h1>

  <p><strong>面向短时、高频执行的轻量级 Rust JavaScript 引擎。</strong></p>

  <p>
    <img alt="Rust" src="https://img.shields.io/badge/Rust-1.80%2B-orange?style=for-the-badge&logo=rust" />
    <img alt="Platform" src="https://img.shields.io/badge/Platform-Linux%20first-blue?style=for-the-badge" />
    <img alt="Engine" src="https://img.shields.io/badge/Engine-Rust%20bytecode%20VM-success?style=for-the-badge" />
    <img alt="License" src="https://img.shields.io/badge/License-MITNC--1.0-lightgrey?style=for-the-badge" />
  </p>
</div>

[English](../README.md)

OxideJS 是一个用 Rust 编写的独立 JavaScript 引擎，面向启动快、运行时间短、调用频繁的场景，例如 agent 工具调用、脚本沙箱、数据转换流水线和嵌入式运行时。它实现了实用的 ECMAScript 子集，自带字节码、寄存器式虚拟机、对象模型、共享运行时内核、原生内置对象、CLI、持久 server 和 test262 runner。

## 状态

项目处于活跃开发阶段，尚未发布 1.0。当前 Rust workspace 已包含解析器、编译管线、虚拟机、内置对象、带持久 server 的 CLI 以及兼容性测试 runner。执行方式为字节码解释，不含 JIT 层。兼容性通过内置的 test262 runner 测量；最近一次记录的快照保存在 [docs/generated/test262-report.md](generated/test262-report.md)，它对应特定命令、构建配置和修订版本，并不构成长期保证。

## 主要特性

- **Rust workspace**：21 个 crate，覆盖解析、编译、运行时执行、内置对象、命令行工具和兼容性测试。
- **自研引擎**：自研字节码、256 槽寄存器虚拟机、64 位 NaN-boxing `JsValue`、基于 shape 的隐藏类，以及用于属性访问的内联缓存。
- **多 pass 编译器**：基于 `oxc` 的解析器、AST 到 IR 的生成、常量折叠、CFG 构建、活跃性分析、死代码消除、寄存器分配、调用窗口编码和模块展平。
- **共享内核，隔离会话**：进程级 `KernelCore` 共享驻留键、shape、已编译模块和属性模板。每个 VM 拥有自己的 `KernelSession`，管理内置对象世界和全局状态，并配有原地标记清除的会话 GC，因此预热过的 VM 可以安全复用。
- **实用的 ECMAScript 能力**：标准内置对象、模块、闭包、类、生成器和 async 函数、Promise 与顶层 await、`eval`、`with`、`Temporal`、类型化数组、`Atomics`、`Proxy`/`Reflect` 以及 `DisposableStack`。
- **配套工具**：`oxide` 二进制提供 `eval`、`run`、`compile`、`bench`、REPL 和持久 server 管理；`test262-runner` 用于执行兼容性测试套件。

## 快速开始

需要 Rust 1.80 或更新版本、`cargo-nextest` 和 Python 3。在 x86_64 Linux 上，workspace 配置还需要 `sccache` 和 `mold`。克隆仓库后运行一次 `bash scripts/setup_dev.sh`，即可配置钩子并检查本地工具。

```bash
# 构建整个 workspace
cargo build --workspace

# 运行某个 crate 的单元与集成测试
cargo nextest run -p oxide_vm

# 执行一段内联表达式
cargo run --release -p oxide_cli -- eval "1 + 2"

# 执行 JavaScript 文件
cargo run --release -p oxide_cli -- run tests/stress/arith_ops.js
```

环境配置和质量检查见 [DEVELOPMENT.md](DEVELOPMENT.md)，crate 测试与 test262 模式见 [TESTING.md](TESTING.md)，基准测试与基线规则见 [BENCHMARKING.md](BENCHMARKING.md)。

## 架构

```text
JavaScript source
      |
      v
oxide_parser (oxc AST) -> oxide_emit (IR) -> oxide_fold
      |
      v
optional DCE -> CFG/liveness -> precise DCE -> register allocation -> call windows
      |
      v
lower to bytecode -> flatten submodules -> CodeForge cache
      |
      v
VmPool -> Vm (registers, call frames, session GC) -> JsValue
```

workspace 把共享基础、编译 pass、运行时组件和入口拆成不同层次，依赖方向有明确约束。`KernelCore` 通过 `Arc` 在多个 VM 之间共享，每个 `Vm` 则保留线程相关的会话状态。crate 索引和跨 crate 契约见 [docs/architecture/README.md](architecture/README.md) 与 [docs/architecture/overview.md](architecture/overview.md)。

## 持久 server

`oxide server start` 会在回环 TCP 端口 `4242` 上启动脱离终端的守护进程，复用预热好的 VM 池，并使用本地 sidecar token 做认证。`oxide server start --rm` 运行独立进程，使用唯一 socket 路径和空闲超时。状态、健康检查、日志、forge 查询、重启、清理和 watchdog 命令见 [SERVER.md](SERVER.md)，帧协议见 [docs/spec/server-protocol.md](spec/server-protocol.md)。

## 文档

- [架构](architecture/README.md)与[架构概览](architecture/overview.md)
- [术语表](GLOSSARY.md)
- [新手上路](ONBOARDING.md)
- [开发指南](DEVELOPMENT.md)
- [测试](TESTING.md)与[兼容性](COMPATIBILITY.md)
- [基准测试](BENCHMARKING.md)
- [CLI 参考](CLI.md)
- [在 Rust 中嵌入](EMBEDDING.md)
- [持久 server](SERVER.md)
- [安全与沙箱边界](SECURITY.md)
- [部署](DEPLOYMENT.md)
- [路线图](ROADMAP.md)
- [贡献指南](../CONTRIBUTING.md)与[提交信息风格](commit-style.md)
- [架构决策记录](adr/)

## 许可证

OxideJS 采用 MIT + NO CLAUDE License（MITNC-1.0）发布：MIT 式权限适用于所有人，但 Anthropic, PBC 及其关联实体、代其行事的人员与自动系统除外，并保留文本与数据挖掘权利。详见 [LICENSE](../LICENSE)。
