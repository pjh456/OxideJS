//! 环境记录描述：作用域环境 ID、种类、父链与绑定声明种类。
//!
//! 纯静态描述：`CompileCtx` 持有环境记录表，作用域压弹时同步分配/弹出记录，
//! `SymbolTable` 的 Scope 与 Binding 挂环境 ID。捕获分析与 eval 预扫描后续按
//! 环境层级消费本描述，发射路径不读本模块。

use oxide_parser::VariableDeclarationKind;

/// 环境记录 ID：环境记录表下标。表只追加不复用，0 号恒为全局环境。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct EnvRecordId(pub(crate) u32);

impl EnvRecordId {
    /// 根环境记录 ID：全局环境是表中第一条记录。
    pub(crate) const ROOT: EnvRecordId = EnvRecordId(0);

    /// 表下标。
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// 环境记录种类：全局、函数、块，以及为对象与模块环境预留的两类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnvKind {
    Global,
    Function,
    Block,
    /// 对象环境（with 环境对象、eval 对象环境），预留未接入。
    #[allow(dead_code)]
    Object,
    /// 模块环境，预留未接入。
    #[allow(dead_code)]
    Module,
}

/// 绑定声明种类：var 族声明提升到函数环境，词法族声明留在词法环境。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingDecl {
    /// var / 函数声明 / 隐式全局 / builtin 预登记。
    Var,
    /// let / const / class / 导入声明。
    Lexical,
}

impl BindingDecl {
    /// 按 parser 声明种类归类：Var 为 var 族，Let/Const 为词法族。
    pub(crate) fn from_declaration_kind(kind: VariableDeclarationKind) -> Self {
        if matches!(kind, VariableDeclarationKind::Var) {
            BindingDecl::Var
        } else {
            BindingDecl::Lexical
        }
    }
}

/// 单条环境记录：种类与父环境。全局环境父为 None。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnvRecord {
    pub(crate) kind: EnvKind,
    pub(crate) parent: Option<EnvRecordId>,
}

/// 环境记录表：只追加分配，表下标即环境 ID。
#[derive(Debug, Default)]
pub(crate) struct EnvRecordTable {
    records: Vec<EnvRecord>,
}

impl EnvRecordTable {
    /// 构造环境记录表：预置全局环境，保证根 ID 恒有效。
    pub(crate) fn new() -> Self {
        Self {
            records: vec![EnvRecord {
                kind: EnvKind::Global,
                parent: None,
            }],
        }
    }

    /// 分配给定种类与父环境的记录，返回其 ID。
    pub(crate) fn alloc(&mut self, kind: EnvKind, parent: Option<EnvRecordId>) -> EnvRecordId {
        let id = EnvRecordId(self.records.len() as u32);
        self.records.push(EnvRecord { kind, parent });
        id
    }

    /// 取记录；下标越界返回 None。
    pub(crate) fn get(&self, id: EnvRecordId) -> Option<&EnvRecord> {
        self.records.get(id.index())
    }

    /// 取记录种类；下标越界返回 None。
    #[allow(dead_code)]
    pub(crate) fn kind_of(&self, id: EnvRecordId) -> Option<EnvKind> {
        self.get(id).map(|record| record.kind)
    }

    /// 弹出最内层记录；全局环境（0 号）不弹，与符号表作用域弹出守卫一致。
    pub(crate) fn pop(&mut self) {
        if self.records.len() > 1 {
            self.records.pop();
        }
    }

    /// 自内向外沿父链遍历，含自身；父缺失或下标越界即止。
    pub(crate) fn walk(&self, start: EnvRecordId) -> impl Iterator<Item = EnvRecordId> + '_ {
        let mut current = Some(start);
        std::iter::from_fn(move || {
            let id = current?;
            current = self.get(id).and_then(|record| record.parent);
            Some(id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{BindingDecl, EnvKind, EnvRecordId, EnvRecordTable};
    use oxide_parser::VariableDeclarationKind;

    #[test]
    fn global_is_root_and_single_record() {
        let table = EnvRecordTable::new();
        assert_eq!(table.kind_of(EnvRecordId::ROOT), Some(EnvKind::Global));
        assert_eq!(table.walk(EnvRecordId::ROOT).count(), 1);
        assert_eq!(table.get(EnvRecordId(1)), None);
    }

    #[test]
    fn parent_chain_from_inner_to_outer() {
        let mut table = EnvRecordTable::new();
        let function = table.alloc(EnvKind::Function, Some(EnvRecordId::ROOT));
        let block = table.alloc(EnvKind::Block, Some(function));
        let chain: Vec<_> = table.walk(block).collect();
        assert_eq!(chain, vec![block, function, EnvRecordId::ROOT]);
        assert_eq!(table.get(block).unwrap().parent, Some(function));
        assert_eq!(table.get(function).unwrap().parent, Some(EnvRecordId::ROOT));
        assert_eq!(table.get(EnvRecordId::ROOT).unwrap().parent, None);
    }

    #[test]
    fn kinds_cover_global_function_block_and_reserved() {
        // 全局/函数/块三类已接入；对象与模块两类预留，种类互不相等。
        let mut table = EnvRecordTable::new();
        let object = table.alloc(EnvKind::Object, Some(EnvRecordId::ROOT));
        let module = table.alloc(EnvKind::Module, Some(object));
        assert_eq!(table.kind_of(object), Some(EnvKind::Object));
        assert_eq!(table.kind_of(module), Some(EnvKind::Module));
        assert_ne!(EnvKind::Object, EnvKind::Module);
    }

    #[test]
    fn binding_decl_maps_declaration_kind() {
        assert_eq!(BindingDecl::from_declaration_kind(VariableDeclarationKind::Var), BindingDecl::Var);
        assert_eq!(BindingDecl::from_declaration_kind(VariableDeclarationKind::Let), BindingDecl::Lexical);
        assert_eq!(BindingDecl::from_declaration_kind(VariableDeclarationKind::Const), BindingDecl::Lexical);
    }

    #[test]
    fn pop_never_drops_root() {
        let mut table = EnvRecordTable::new();
        let first = table.alloc(EnvKind::Block, Some(EnvRecordId::ROOT));
        table.alloc(EnvKind::Block, Some(first));
        table.pop();
        table.pop();
        table.pop();
        assert_eq!(table.kind_of(EnvRecordId::ROOT), Some(EnvKind::Global));
        assert_eq!(table.walk(EnvRecordId::ROOT).count(), 1);
    }
}
