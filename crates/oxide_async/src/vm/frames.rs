//! 调用帧与完成值类型：本体在 oxide_heap（[`oxide_heap::frames`]），本模块再导出。

pub use oxide_heap::frames::*;

#[cfg(test)]
mod tests {
    use super::CallFrame;

    /// CallFrame 尺寸钉：constructed_this 的判别位并入尾部 bool 组后，
    /// 帧固定 104 字节（Option 包装时代为 112 字节）。
    #[test]
    fn call_frame_size_pinned() {
        assert_eq!(std::mem::size_of::<CallFrame>(), 104);
    }
}
