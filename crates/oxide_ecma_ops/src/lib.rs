//! oxide_ecma_ops — ECMA-262 纯强转与比较抽象操作。
//!
//! ToNumber / ToString / ToBoolean / ToInt32 / ToUint32 / ToLength /
//! ToIntegerOrInfinity、SameValue / SameValueZero / 严格相等 / 宽松相等原始值
//! 核心 / 关系比较、Number 格式化与 BigInt 辅助。全部函数只依赖
//! [`oxide_types`] 的值模型，无宿主与异常通道。
//!
//! 对象完整强转（ToPrimitive / ToObject 与 `*_full` 族）需要 `VmHost`，
//! 在 `oxide_runtime_api`。

pub mod coercion;
