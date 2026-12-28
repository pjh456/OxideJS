//! AST 结构哈希与编译缓存键。
//!
//! 生产编译缓存键（code cache）由 `compiled_module_cache_key` 计算：先哈希 eval
//! 协议版本（`EVAL_DIRECT_PROTO_VERSION`），再对源文本取 64 位摘要，版本 bump
//! 使旧版本键一律失效。源文本唯一确定编译产物（解析与编译均为确定性函数），
//! 故「同键必同模块」由构造保证；仅空白或注释不同的源文本会判为不同键（缓存
//! 未命中，重编译一次），不产生错模块复用。
//!
//! `structural_hash` 与 `compiled_module_hash` 是 AST 结构哈希，供结构相等判断
//! 与测试使用，不作生产缓存键。`structural_hash` 为粗粒度，忽略变量声明名、
//! 标识符读、import 本地名与函数参数等大部分绑定名（含声明/参数位置的解构形态）；
//! `compiled_module_hash` 为精确键，额外纳入绑定名：标识符形态直接计入，解构
//! 形态（数组/对象/默认值 pattern）递归计入键、名、默认值表达式与 rest 的完整结构。
//! 函数声明名、类名与 catch 参数标识名是编译产物物化名，两种粒度下恒计入哈希；
//! 解构赋值目标的完整结构（元素数、键、rest、默认值表达式）两种粒度下均计入，
//! 其内部绑定名仅精确键计入。

use oxide_parser::{
    Argument, ArrayAssignmentTarget, ArrayExpressionElement, AssignmentTarget, AssignmentTargetMaybeDefault,
    AssignmentTargetProperty, BindingPattern, ChainElement, Class, ClassElement, Declaration,
    ExportDefaultDeclarationKind, Expression, ForStatementInit, ForStatementLeft, Function, ImportDeclarationSpecifier,
    ModuleExportName, ObjectAssignmentTarget, ObjectPropertyKind, PropertyKey, SimpleAssignmentTarget, Statement,
};
use std::hash::Hash;

/// 哈希域标识：各语法域占用独立哈希空间，避免跨类型同形节点
/// （如语句与表达式字段结构相同）发生碰撞。
#[derive(Hash)]
enum HashDomain {
    Statement,
    Expression,
    ClassElement,
    PropertyKey,
    ObjectPropertyKind,
    SimpleAssignmentTarget,
}

/// 结构哈希统一入口：先哈希域标识、再哈希变体判别符，最后分派到臂内载荷，
/// 保证跨域同形节点不碰撞。
macro_rules! hash_match {
    ($domain:expr, $value:expr, $h:expr, { $($arms:tt)* }) => {{
        $domain.hash($h);
        std::mem::discriminant($value).hash($h);
        match $value {
            $($arms)*
        }
    }};
}

mod class;
mod expression;
mod property;
mod statement;
mod target;

/// 粗粒度结构哈希：忽略变量声明名、标识符读、import 本地名与函数参数等大部分
/// 绑定名，仅保留编译产物依赖的函数声明名、类名与 catch 参数标识名，
/// 用于结构相等即命中的缓存判断。
pub fn structural_hash(program: &oxide_parser::Program) -> u64 {
    hash_program(program, false)
}

/// AST 精确结构哈希：在粗粒度键基础上额外纳入标识符形态的绑定名。
///
/// 供结构相等判断与测试使用；生产编译缓存键已改用 `compiled_module_cache_key`
/// （源文本摘要，由构造保证同键同模块），本函数不再作生产键。
pub fn compiled_module_hash(program: &oxide_parser::Program) -> u64 {
    hash_program(program, true)
}

/// 生产编译缓存键：先哈希 eval 协议版本，再对源文本取 64 位摘要，作 CodeForge 的键。
///
/// # 为什么源文本作键
/// 源文本唯一确定编译产物：解析与编译均为确定性函数，同一源文本在固定编译器
/// 配置下必得同一模块。故「同键必同模块」由构造保证；不同源文本几乎必得不同键
/// （64 位摘要碰撞概率约 1e-10，debug 断言兜底检测）。
///
/// # 为什么混入协议版本
/// eval 隐藏实参、帧寄存器数量、meta 布局或解包契约变化时，旧编译产物的帧布局
/// 与新运行期不匹配。版本进键使协议 bump 后旧版本键一律失效，旧产物不再跨版本
/// 复用，避免撞词法检查静默失效。
///
/// # 边界与取舍
/// 仅空白或注释不同的源文本会判为不同键，代价是一次缓存未命中与重编译，
/// 不产生错模块复用。这是用命中率换键的构造可靠性。
///
/// # 副作用
/// 无（纯函数，只读源文本）。
pub fn compiled_module_cache_key(source: &str) -> u64 {
    use std::hash::Hasher;
    let mut h = rustc_hash::FxHasher::default();
    oxide_bytecode::opcode::EVAL_DIRECT_PROTO_VERSION.hash(&mut h);
    source.hash(&mut h);
    h.finish()
}

fn hash_program(program: &oxide_parser::Program, include_binding_names: bool) -> u64 {
    use std::hash::Hasher;

    let mut h = rustc_hash::FxHasher::default();

    for stmt in &program.body {
        statement::hash_statement(stmt, &mut h, include_binding_names);
    }

    // directives 决定脚本/函数严格模式：不纳入 hash 时 `"use strict"; f()`
    // 与 `f()` 缓存键相同，复用错误字节码（严格标志随缓存命中错配）。
    for directive in &program.directives {
        directive.directive.as_str().hash(&mut h);
    }

    h.finish()
}

/// 哈希 `BindingPattern` 的完整结构：标识符形态计绑定名，解构形态（数组/对象/
/// 默认值 pattern）递归计入键、名、默认值表达式与 rest 的完整结构。
///
/// # 边界与前提
/// - 只由 `include_binding_names` 为真的调用点使用（变量声明、函数与箭头参数、
///   方法参数、catch 参数），故嵌套调用对 `hash_expression` / `hash_property_key`
///   硬编码传 `true`。
///
/// # 注意事项
/// - 数组省略位与 rest 有无须以哨兵区分：位置敏感，`[a, , b]` 与 `[a, b, ]`
///   同长不同位，`[a, b]` 与 `[a, b, ...r]` 结构不同。
fn hash_binding_pattern(pattern: &BindingPattern, h: &mut rustc_hash::FxHasher) {
    // 变体判别符先行：数组与对象模式同形（同元素/属性数）时字节码不同，
    // 缺判别符则空模式与空模式、同长模式互相碰撞。
    std::mem::discriminant(pattern).hash(h);
    match pattern {
        BindingPattern::BindingIdentifier(ident) => {
            ident.name.as_str().hash(h);
        }
        BindingPattern::ArrayPattern(ap) => {
            (ap.elements.len() as u32).hash(h);
            for elem in &ap.elements {
                match elem {
                    Some(bp) => hash_binding_pattern(bp, h),
                    // 省略位（如 `[a, , b]`）与有值位须区分：位置敏感。
                    None => 0u8.hash(h),
                }
            }
            if let Some(rest) = &ap.rest {
                1u8.hash(h);
                hash_binding_pattern(&rest.argument, h);
            }
        }
        BindingPattern::ObjectPattern(op) => {
            (op.properties.len() as u32).hash(h);
            for prop in &op.properties {
                property::hash_property_key(&prop.key, h, true);
                hash_binding_pattern(&prop.value, h);
            }
            if let Some(rest) = &op.rest {
                1u8.hash(h);
                hash_binding_pattern(&rest.argument, h);
            }
        }
        BindingPattern::AssignmentPattern(ap) => {
            hash_binding_pattern(&ap.left, h);
            // 默认值表达式是字节码依赖（发射时求值入池），须计入，不能只哈希左值名。
            expression::hash_expression(&ap.right, h, true);
        }
    }
}

/// 函数体哈希：statements 之后追加 directives。
///
/// directives 决定函数体严格模式（`"use strict"` 等），不纳入 hash 时嵌套
/// 函数/方法体 strict 标志随缓存键错配复用错误字节码（this 绑定语义漂移）。
fn hash_function_body(
    body: &oxide_parser::FunctionBody<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool,
) {
    for stmt in &body.statements {
        statement::hash_statement(stmt, h, include_binding_names);
    }
    for directive in &body.directives {
        directive.directive.as_str().hash(h);
    }
}

#[cfg(test)]
mod tests {
    use super::compiled_module_cache_key;
    use std::hash::{Hash, Hasher};

    /// 生产缓存键回归：for 语句空槽位置碰撞。
    ///
    /// `for(false;; false)` 的 init/test/update 为 false/空/false，
    /// `for(false; false;)` 为 false/false/空：两程序结构不同、字节码不同
    /// （前者 4 条指令 2 个寄存器，后者 6 条指令 3 个寄存器）。旧 AST 结构哈希
    /// 对空槽不计判别符，二者算出同一键，缓存命中复用错模块致堆破坏。生产缓存
    /// 键为源文本摘要，两源文本必异键，由构造杜绝错命中。
    #[test]
    fn cache_key_distinguishes_for_statement_empty_slots() {
        let empty_test = "for(false\n;;false\n) {\n  break;\n}\n";
        let empty_update = "for(false\n;false\n;\n) {\n  break;\n}\n";
        assert_ne!(
            compiled_module_cache_key(empty_test),
            compiled_module_cache_key(empty_update),
            "for 语句空槽位置不同须异键，防错模块复用"
        );
    }

    /// 同源文本必同键：这是缓存命中返回同一模块的前提。
    #[test]
    fn cache_key_stable_for_identical_source() {
        let src = "for(false\n;false\n;\n) {\n  break;\n}\n";
        assert_eq!(compiled_module_cache_key(src), compiled_module_cache_key(src));
    }

    /// 跨 eval 协议版本同源须异键：版本进键后旧键一律失效，旧契约产物不在新版本
    /// 下复用。手工以另一版本常量重算键，与当前版本键比对。
    #[test]
    fn cache_key_differs_across_eval_proto_versions() {
        let src = "var nodel = 7; eval('nodel');";
        let current = compiled_module_cache_key(src);

        // 以另一版本常量手工重算：键函数先哈希版本再哈希源文本，键必不同。
        let other_version = oxide_bytecode::opcode::EVAL_DIRECT_PROTO_VERSION + 1;
        let mut h = rustc_hash::FxHasher::default();
        other_version.hash(&mut h);
        src.hash(&mut h);
        assert_ne!(current, h.finish(), "不同 eval 协议版本下同源须异键");
    }

    /// 仅空白不同的源文本判为不同键：代价是一次缓存未命中与重编译，不产生错命中。
    #[test]
    fn cache_key_differs_on_whitespace_only() {
        assert_ne!(
            compiled_module_cache_key("for(false;;false){break;}"),
            compiled_module_cache_key("for(false;;false) { break; }"),
            "仅空白不同须异键（安全的缓存未命中）"
        );
    }
}
