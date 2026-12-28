//! async_suite：异步与事件相关语义测试。async/await、异步生成器、
//! EventTarget 与异常值通道；promise 语义测试在 promise_tests.rs。

#[path = "../support/mod.rs"]
mod support;

mod async_gen_delegation_tests;
mod async_reason_identity_tests;
mod async_tests;
mod event_target_tests;
mod exception_channel_tests;
mod function_caller_tests;
