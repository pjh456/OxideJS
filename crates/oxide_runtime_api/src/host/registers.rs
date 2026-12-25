//! 寄存器与 native 实参读取子 trait。

use oxide_types::value::JsValue;

/// 寄存器访问与 native 实参读取。
pub trait HostRegisters {
    fn reg(&self, idx: u8) -> JsValue;
    fn set_reg(&mut self, idx: u8, val: JsValue);

    /// 当前 native 调用 spill 溢出区的实参个数（寄存器窗口 253 之外的部分）。
    ///
    /// # 边界与前提
    /// - 仅在 native 实现内部、实参仍有效时读取；无溢出时为 0。
    fn native_overflow_count(&self) -> usize;
    /// 读 spill 溢出区第 `i` 个实参（0 基，相对溢出区起点）。
    ///
    /// # 边界与前提
    /// - `i` 必须小于 [`Self::native_overflow_count`]。
    fn native_overflow_at(&self, i: usize) -> JsValue;
    /// 当前 native 调用的完整实参个数（寄存器窗口 + spill 溢出区，不含 receiver）。
    ///
    /// 供支持大实参集的 builtin（如 `String.fromCodePoint`）遍历全部实参；
    /// 尚未改用本接口的 builtin 仍按 `args` 索引读寄存器。
    fn native_arg_count(&self, args: &[u8]) -> usize {
        args.len().saturating_sub(1) + self.native_overflow_count()
    }
    /// 第 `idx` 个实参（0 基，不含 receiver）：窗口内读寄存器，窗口外读 spill 溢出区。
    ///
    /// # 边界与前提
    /// - `idx` 必须小于 [`Self::native_arg_count`]。
    fn native_arg_at(&self, args: &[u8], idx: usize) -> JsValue {
        let window = args.len().saturating_sub(1);
        if idx < window {
            self.reg(args[idx + 1])
        } else {
            self.native_overflow_at(idx - window)
        }
    }
    /// 当前 native 调用是否以构造形态发起（NEW/SUPER native 臂与 `construct_with`
    /// native 臂置 true，普通调用入口置 false，调用结束即恢复）。
    ///
    /// # 边界与前提
    /// - 仅在 native 实现内部读取；构造器 builtin 据此判定向 receiver 物化，
    ///   不得用寄存器推断（native 调用与调用方共享寄存器文件，new.target
    ///   槽在类构造器帧内残留类构造器对象）。
    fn constructing_native(&self) -> bool;
}
